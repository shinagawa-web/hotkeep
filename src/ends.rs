use std::collections::BTreeSet;

use crate::NEVER;

const TIME_BITS: u32 = 42;
const TIME: i64 = (1 << TIME_BITS) - 1;
const LONGEST_DELAY: i64 = (1 << (i64::BITS - 1 - TIME_BITS)) - 1;

#[derive(Clone, Copy)]
pub struct End(i64);

impl End {
    pub fn new(time: i64) -> End {
        End(time)
    }

    pub fn later(self, time: i64) -> Option<End> {
        let held = self.held();
        let range = held..=held.saturating_add(LONGEST_DELAY);
        let fits = range.contains(&time) && time <= TIME;
        fits.then(|| End::delayed(time, time - held))
    }

    fn delayed(time: i64, delay: i64) -> End {
        let mark = i64::from(delay > 0) << (i64::BITS - 1);
        End(mark | delay << TIME_BITS | time)
    }

    fn is_delayed(self) -> bool {
        self.0 < 0 && self.0 != NEVER
    }

    pub fn time(self) -> i64 {
        if self.is_delayed() {
            self.0 & TIME
        } else {
            self.0
        }
    }

    pub fn held(self) -> i64 {
        let delay = self.0 >> TIME_BITS & LONGEST_DELAY;
        self.time() - delay * i64::from(self.is_delayed())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Due {
    high: i32,
    low: u32,
    position: u32,
}

impl Due {
    pub fn new(expiry: i64, position: usize) -> Due {
        Due {
            high: (expiry >> 32) as i32,
            low: expiry as u32,
            position: position as u32,
        }
    }

    pub fn expiry(self) -> i64 {
        i64::from(self.high) << 32 | i64::from(self.low)
    }

    pub fn rank(self) -> i128 {
        i128::from(self.expiry()) << 32 | i128::from(self.position)
    }

    pub fn position(self) -> usize {
        self.position as usize
    }
}

pub trait Order {
    fn add(&mut self, due: Due);
    fn leave_out(&mut self, due: Due);
}

impl Order for BTreeSet<Due> {
    fn add(&mut self, due: Due) {
        self.insert(due);
    }

    fn leave_out(&mut self, due: Due) {
        self.remove(&due);
    }
}

pub fn change_due(order: &mut impl Order, position: usize, before: i64, after: i64) {
    if before == after {
        return;
    }
    if before != NEVER {
        order.leave_out(Due::new(before, position));
    }
    if after != NEVER {
        order.add(Due::new(after, position));
    }
}

pub fn move_due(order: &mut impl Order, expiry: i64, from: usize, to: usize) {
    change_due(order, from, expiry, NEVER);
    change_due(order, to, NEVER, expiry);
}
