use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::{CLOCK, LEAST_USED, POLICY, random};

pub const IDLE_TIMES: i64 = 1 << 24;
const FIRST: u32 = 5;
const MOST: u32 = 255;
const SLOWER: u32 = 10;
const MINUTE: u32 = 600;
const TIES: i64 = (1 << 31) - 1;

static COUNTED_SINCE: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static CHANCE: Cell<u64> = Cell::new(random() as u64 | 1);
}

pub fn are_counted() -> bool {
    POLICY.load(Relaxed) == LEAST_USED
}

pub fn follow(policy: u8) {
    if policy == LEAST_USED && !are_counted() {
        COUNTED_SINCE.store((CLOCK.load(Relaxed) | MOST) + 1, Relaxed);
    }
    POLICY.store(policy, Relaxed);
}

pub fn first() -> u32 {
    if are_counted() {
        with_count(FIRST)
    } else {
        CLOCK.load(Relaxed)
    }
}

pub fn with_count(count: u32) -> u32 {
    time() | count
}

pub fn note(used: &AtomicU32) {
    if are_counted() {
        count_one(used);
    } else {
        used.store(CLOCK.load(Relaxed), Relaxed);
    }
}

pub fn keep(before: &AtomicU32, after: &AtomicU32) {
    if are_counted() {
        count_one(before);
        after.store(before.load(Relaxed), Relaxed);
    }
}

pub fn count(used: u32) -> u32 {
    if used < COUNTED_SINCE.load(Relaxed) {
        return FIRST;
    }
    let minutes = (time() / MINUTE).saturating_sub((used & !MOST) / MINUTE);
    (used & MOST).saturating_sub(minutes)
}

pub fn rank(used: u32) -> i64 {
    (i64::from(count(used)) << 55) | (i64::from(used >> 8) << 31)
}

pub fn break_tie(rank: i64, policy: u8) -> i64 {
    if policy == LEAST_USED {
        rank | (chance() as i64 & TIES)
    } else {
        rank
    }
}

pub fn without_tie(rank: i64, policy: u8) -> i64 {
    if policy == LEAST_USED {
        rank & !TIES
    } else {
        rank
    }
}

fn time() -> u32 {
    let time = CLOCK.load(Relaxed) & !MOST;
    time.max(COUNTED_SINCE.load(Relaxed))
}

#[inline(never)]
fn count_one(used: &AtomicU32) {
    let before = used.load(Relaxed);
    let count = count(before);
    let is_counted = count < MOST && is_chosen(count.saturating_sub(FIRST) * SLOWER + 1);
    let after = with_count(count + u32::from(is_counted));
    if after != before {
        used.store(after, Relaxed);
    }
}

fn is_chosen(among: u32) -> bool {
    among == 1 || (chance() >> 32).is_multiple_of(among.into())
}

fn chance() -> u64 {
    let mut chance = CHANCE.get();
    chance ^= chance << 13;
    chance ^= chance >> 7;
    chance ^= chance << 17;
    CHANCE.set(chance);
    chance
}
