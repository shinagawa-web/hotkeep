use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU64, Ordering::Relaxed};

use crate::{DATABASES, Filled, SHARDS, choose_filled, shard_count};

const SIZES: usize = 33;

#[repr(align(128))]
struct Room {
    opened: Filled,
    used: Filled,
    sizes: [AtomicU32; SIZES],
    keys: AtomicIsize,
}

static ROOM: [Room; DATABASES] = [const {
    Room {
        opened: [const { AtomicU64::new(0) }; SHARDS / 64],
        used: [const { AtomicU64::new(0) }; SHARDS / 64],
        sizes: [const { AtomicU32::new(0) }; SIZES],
        keys: AtomicIsize::new(0),
    }
}; DATABASES];

fn size(room: usize) -> usize {
    let bits = usize::BITS - room.next_power_of_two().leading_zeros();
    bits as usize * usize::from(room > 0)
}

pub fn change(number: usize, before: usize, after: usize) {
    let room = &ROOM[number / SHARDS];
    let (before, after) = (size(before), size(after));
    if before == after {
        return;
    }
    room.sizes[after].fetch_add(1, Relaxed);
    room.sizes[before].fetch_sub(1, Relaxed);
    let shard = number % SHARDS;
    let (word, bit) = (&room.opened[shard / 64], 1 << (shard % 64));
    if after == 0 {
        word.fetch_and(!bit, Relaxed);
    } else {
        word.fetch_or(bit, Relaxed);
        room.used[shard / 64].fetch_or(bit, Relaxed);
    }
}

pub fn count_keys(database: usize, added: isize) {
    if added != 0 {
        ROOM[database].keys.fetch_add(added, Relaxed);
    }
}

pub fn keys(database: usize) -> isize {
    ROOM[database].keys.load(Relaxed)
}

pub fn note_unused(number: usize) {
    let shard = number % SHARDS;
    let (word, bit) = (&ROOM[number / SHARDS].used[shard / 64], 1 << (shard % 64));
    if word.load(Relaxed) & bit != 0 {
        word.fetch_and(!bit, Relaxed);
    }
}

pub fn next_used(database: usize, from: usize) -> usize {
    let mut wanted = u64::MAX << (from % 64);
    let words = ROOM[database].used[..shard_count() / 64].iter().enumerate();
    for (place, word) in words.skip(from / 64) {
        let used = word.load(Relaxed) & wanted;
        if used != 0 {
            return place * 64 + used.trailing_zeros() as usize;
        }
        wanted = u64::MAX;
    }
    SHARDS
}

fn all_used(databases: &[usize]) -> impl Iterator<Item = u64> {
    (0..shard_count() / 64).map(|place| {
        let words = databases
            .iter()
            .map(|database| &ROOM[*database].used[place]);
        words.fold(0, |all, word| all | word.load(Relaxed))
    })
}

pub fn count_used(databases: &[usize]) -> usize {
    let counts = all_used(databases).map(|word| word.count_ones() as usize);
    counts.sum()
}

pub fn list_used(databases: &[usize]) -> Vec<usize> {
    let shards = all_used(databases)
        .enumerate()
        .flat_map(|(place, mut word)| {
            (0..word.count_ones()).map(move |_| {
                let bit = word.trailing_zeros() as usize;
                word &= word - 1;
                place * 64 + bit
            })
        });
    shards.collect()
}

pub fn most(database: usize) -> usize {
    let sizes = &ROOM[database].sizes[1..];
    let largest = sizes.iter().rposition(|count| count.load(Relaxed) > 0);
    1 << largest.unwrap_or_default()
}

pub fn choose(database: usize) -> Option<usize> {
    choose_filled(&ROOM[database].opened)
}

pub fn is_opened(database: usize, shard: usize) -> bool {
    ROOM[database].opened[shard / 64].load(Relaxed) >> (shard % 64) & 1 == 1
}
