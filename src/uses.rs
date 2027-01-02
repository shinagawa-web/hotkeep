use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::measures::{DECAY_TIME, LOG_FACTOR, SETTINGS};
use crate::{ANY, ANY_ENDING, CLOCK, LEAST_USED, LEAST_USED_ENDING, POLICY, random};

pub const IDLE_TIMES: i64 = 1 << 24;
const FIRST: u32 = 5;
const MOST: u32 = 255;
const MINUTE: u32 = 600;
const TIES: i64 = (1 << 31) - 1;

static COUNTED_SINCE: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static CHANCE: Cell<u64> = Cell::new(random() as u64 | 1);
}

fn counts(policy: u8) -> bool {
    matches!(policy, LEAST_USED | LEAST_USED_ENDING)
}

fn has_ties(policy: u8) -> bool {
    counts(policy) || matches!(policy, ANY | ANY_ENDING)
}

pub fn are_counted() -> bool {
    counts(POLICY.load(Relaxed))
}

pub fn follow(policy: u8) {
    if counts(policy) && !are_counted() {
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
    let steps = minutes.checked_div(SETTINGS[DECAY_TIME].get() as u32);
    (used & MOST).saturating_sub(steps.unwrap_or(0))
}

pub fn rank(used: u32) -> i64 {
    (i64::from(count(used)) << 55) | (i64::from(used >> 8) << 31)
}

pub fn break_tie(rank: i64, policy: u8) -> i64 {
    if has_ties(policy) {
        rank | (chance() as i64 & TIES)
    } else {
        rank
    }
}

pub fn without_tie(rank: i64, policy: u8) -> i64 {
    if has_ties(policy) { rank & !TIES } else { rank }
}

fn time() -> u32 {
    let time = CLOCK.load(Relaxed) & !MOST;
    time.max(COUNTED_SINCE.load(Relaxed))
}

#[inline(never)]
fn count_one(used: &AtomicU32) {
    let before = used.load(Relaxed);
    let count = count(before);
    let grown = u64::from(count.saturating_sub(FIRST));
    let is_counted =
        count < MOST && (grown == 0 || is_chosen(grown * SETTINGS[LOG_FACTOR].get() as u64 + 1));
    let after = with_count(count + u32::from(is_counted));
    if after != before {
        used.store(after, Relaxed);
    }
}

fn is_chosen(among: u64) -> bool {
    among == 1 || (chance() >> 32).is_multiple_of(among)
}

fn chance() -> u64 {
    let mut chance = CHANCE.get();
    chance ^= chance << 13;
    chance ^= chance >> 7;
    chance ^= chance << 17;
    CHANCE.set(chance);
    chance
}
