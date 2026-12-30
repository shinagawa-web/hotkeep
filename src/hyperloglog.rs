use std::f64::consts::LN_2;
use std::hash::{DefaultHasher, Hasher};
use std::mem;

use crate::counts;
use crate::{
    Item, Key, Locks, NEVER, Outcome, Value, WRONG_TYPE, change_stored, find_shard, hash_key,
    lock_all, lock_shard,
};

const MARK: &[u8] = b"HLL:";
const COUNTED_BEFORE: &[u8] = b"HLL=";
const COUNTED: &[u8] = b"HLL#";
const COUNT_LENGTH: usize = 2 * size_of::<u64>();
const REGISTERS: usize = 16384;
const REGISTER_BITS: u32 = REGISTERS.ilog2();
const RANK_BITS: u32 = 6;
const RANKS: usize = 1 << RANK_BITS;
const FIRST_BYTES: u8 = ((REGISTERS * RANKS) >> 16) as u8;
const SMALL_LIMIT: usize = 1000;
const LARGE_LENGTH: usize = MARK.len() + REGISTERS / 4 * 3;
const SUM_FACTOR: u64 = 0x9e37_79b9_7f4a_7c15;
const EXACT_RANK: u32 = 14;
const TOGETHER: usize = 64;
const PACKED_TOGETHER: usize = TOGETHER / 4 * 3;
const NOT_VALID: &str = "-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";

const DAMAGED: &str = "-INVALIDOBJ Corrupted HLL object detected\r\n";

type Entry = [u8; 3];

enum Merged {
    Few(Vec<u32>),
    All(Vec<u8>),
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

fn kept_count(text: &[u8]) -> Option<i64> {
    let (counted, sum) = text.split_last_chunk()?;
    let (_, count) = counted.split_last_chunk()?;
    let is_right = text.starts_with(COUNTED) && sum_up(counted) == u64::from_le_bytes(*sum);
    is_right.then_some(!i64::from_be_bytes(*count))
}

fn keep_count(text: &mut Box<[u8]>, count: i64) {
    let length = without_count(text).len();
    let mut bytes = mem::take(text).into_vec();
    bytes.truncate(length);
    bytes.reserve_exact(COUNT_LENGTH);
    bytes[..MARK.len()].copy_from_slice(COUNTED);
    bytes.extend((!count).to_be_bytes());
    bytes.extend(sum_up(&bytes).to_le_bytes());
    *text = bytes.into();
}

fn check(text: &[u8]) -> Outcome<&[u8]> {
    let text = without_count(text);
    let marks = [MARK, COUNTED_BEFORE, COUNTED];
    let content = marks.iter().find_map(|mark| text.strip_prefix(*mark));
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
    is_valid.then_some(text).ok_or(DAMAGED)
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
            *text = pack_all(&highest);
            true
        }
    }
}

fn spread(packed: u64) -> u64 {
    let halves = packed >> 24 & 0xff_ffff | (packed & 0xff_ffff) << 32;
    let pairs = halves & 0x0000_0fff_0000_0fff | (halves & 0x00ff_f000_00ff_f000) << 4;
    pairs & 0x003f_003f_003f_003f | (pairs & 0x0fc0_0fc0_0fc0_0fc0) << 2
}

fn press(ranks: u64) -> u64 {
    let pairs = ranks & 0x003f_003f_003f_003f | ranks >> 2 & 0x0fc0_0fc0_0fc0_0fc0;
    let halves = pairs & 0x0000_0fff_0000_0fff | pairs >> 4 & 0x00ff_f000_00ff_f000;
    halves << 24 & 0xffff_ff00_0000 | halves >> 32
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
            let ranks = words.map(|word| spread(word).to_le_bytes());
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

fn merge_texts(texts: &[&[u8]]) -> Merged {
    let total = texts.iter().map(|text| entries(text).len()).sum::<usize>();
    if total <= SMALL_LIMIT {
        let joined = texts
            .iter()
            .fold(Vec::new(), |joined, text| join(&joined, entries(text)));
        return Merged::Few(joined);
    }
    let mut highest = vec![0; REGISTERS];
    for text in texts {
        merge(text, &mut highest);
    }
    Merged::All(highest)
}

fn pack(merged: &Merged) -> Vec<u8> {
    match merged {
        Merged::Few(numbers) => pack_few(numbers.iter().copied()),
        Merged::All(highest) => pack_all(highest),
    }
}

fn pack_few(numbers: impl Iterator<Item = u32>) -> Vec<u8> {
    let mut text = MARK.to_vec();
    let filled = numbers.filter(|number| number % RANKS as u32 > 0);
    text.extend(filled.flat_map(to_entry));
    text
}

fn pack_all(highest: &[u8]) -> Vec<u8> {
    let mut text = vec![0; LARGE_LENGTH];
    text[..MARK.len()].copy_from_slice(MARK);
    let mut filled = 0;
    let blocks = text[MARK.len()..].as_chunks_mut::<PACKED_TOGETHER>().0;
    for (block, group) in blocks.iter_mut().zip(highest.as_chunks::<TOGETHER>().0) {
        filled += usize::from(group.iter().map(|rank| u8::from(*rank > 0)).sum::<u8>());
        let mut words = [0; TOGETHER / 8];
        for (word, ranks) in words.iter_mut().zip(group.as_chunks().0) {
            *word = press(u64::from_le_bytes(*ranks));
        }
        for (bytes, word) in block.as_chunks_mut::<6>().0.iter_mut().zip(words) {
            bytes.copy_from_slice(&word.to_be_bytes()[2..]);
        }
    }
    if filled > SMALL_LIMIT {
        return text;
    }
    let ranks = highest.iter().enumerate();
    pack_few(ranks.map(|(register, rank)| (register as u32) << RANK_BITS | u32::from(*rank)))
}

fn estimate_merged(merged: &Merged) -> i64 {
    match merged {
        Merged::Few(numbers) => estimate_few(numbers),
        Merged::All(highest) => estimate(highest),
    }
}

fn estimate_few(numbers: &[u32]) -> i64 {
    let ranks = numbers.iter().map(|number| number % RANKS as u32);
    if ranks.clone().any(|rank| rank > EXACT_RANK) {
        let mut highest = vec![0; REGISTERS];
        for (number, rank) in numbers.iter().zip(ranks) {
            highest[(number >> RANK_BITS) as usize] = rank as u8;
        }
        return estimate(&highest);
    }
    let filled = ranks.clone().map(|rank| u32::from(rank > 0)).sum::<u32>();
    let sum = ranks.map(|rank| u32::from(rank > 0) << (EXACT_RANK - rank));
    let sum = f64::from(sum.sum::<u32>()) / f64::from(1 << EXACT_RANK);
    finish_estimate(sum, REGISTERS as u32 - filled)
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
    let sum = sums.iter().map(|sum| f64::from(*sum)).sum::<f64>() - f64::from(empty);
    finish_estimate(sum, empty)
}

fn finish_estimate(sum: f64, empty: u32) -> i64 {
    let empty = f64::from(empty);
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
    let length = match check(text) {
        Ok(checked) => checked.len(),
        Err(error) => return Some(Err(error)),
    };
    let mut bytes = mem::take(text).into_vec();
    let kept = bytes.split_off(length);
    let mut raised = 0;
    for element in elements {
        let (register, rank) = find_place(element);
        raised += usize::from(raise(&mut bytes, register, rank));
    }
    if raised > 0 {
        bytes[..MARK.len()].copy_from_slice(MARK);
    } else {
        bytes.extend(kept);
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

fn merge_all(keys: &[Key], held: &Locks) -> Outcome<Merged> {
    let mut texts = Vec::with_capacity(keys.len());
    for key in keys {
        let hash = hash_key(key);
        let item = counts::found(held[&find_shard(hash)].get(hash, key));
        match item.map(|item| &item.value) {
            Some(Value::Text(text)) => texts.push(check(text)?),
            Some(Value::Group(_)) => return Err(WRONG_TYPE),
            None => {}
        }
    }
    Ok(merge_texts(&texts))
}

fn store(key: &mut Key, merged: &Merged, held: &mut Locks) -> Option<Option<Item>> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let expiry = shard.get(hash, key).map_or(NEVER, |item| item.expiry());
    let text = Value::Text(pack(merged).into());
    Some(shard.insert(hash, mem::take(key), text, expiry))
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
    let Value::Text(text) = &mut item.value else {
        return Some(Err(WRONG_TYPE));
    };
    if let Some(count) = kept_count(text) {
        return Some(Ok(count));
    }
    let count = match check(text) {
        Ok(checked) => estimate_merged(&merge_texts(&[checked])),
        Err(error) => return Some(Err(error)),
    };
    keep_count(text, count);
    change_stored(memory, item.memory());
    shard.mark_changed(key);
    Some(Ok(count))
}

pub fn run(name: &[u8], keys: &mut [Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let result = if let (b"PFADD", [key, elements @ ..]) = (name, &mut *keys) {
        add(key, elements, held)?.map(|is_changed| format!(":{}\r\n", i32::from(is_changed)))
    } else if let (b"PFCOUNT", [key]) = (name, &*keys) {
        count(key, held)?.map(|count| format!(":{count}\r\n"))
    } else {
        lock_all(keys.iter(), held)?;
        let result = merge_all(keys, held);
        let mut replaced = None;
        if let (b"PFMERGE", Ok(merged)) = (name, &result) {
            replaced = store(&mut keys[0], merged, held)?;
        }
        held.let_go();
        drop(replaced);
        result.map(|merged| match name {
            b"PFMERGE" => "+OK\r\n".to_string(),
            _ => format!(":{}\r\n", estimate_merged(&merged)),
        })
    };
    match result {
        Ok(reply) => replies.extend(reply.as_bytes()),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}
