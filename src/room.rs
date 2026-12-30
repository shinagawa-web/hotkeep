use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use crate::{DATABASES, Filled, SHARDS, choose_filled};

const SIZES: usize = 33;

#[repr(align(128))]
struct Room {
    opened: Filled,
    sizes: [AtomicU32; SIZES],
}

static ROOM: [Room; DATABASES] = [const {
    Room {
        opened: [const { AtomicU64::new(0) }; SHARDS / 64],
        sizes: [const { AtomicU32::new(0) }; SIZES],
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
    }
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
