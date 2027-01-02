use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use crate::measures::{self, SLOTS_COUNTED};
use crate::slots::{SLOTS, find_slot};
use crate::{Key, Name, cluster, commands, replicas};

pub const SETTING: &str = "cluster-slot-stats-enabled";
pub const SPENT: usize = 0;
pub const RECEIVED: usize = 1;
pub const SENT: usize = 2;

static IS_ON: AtomicBool = AtomicBool::new(false);
static COUNTS: [[AtomicU64; SLOTS]; 3] = [const { [const { AtomicU64::new(0) }; SLOTS] }; 3];

pub struct Counted {
    is_on: bool,
    slot: Option<usize>,
    head: usize,
}

thread_local! {
    static CHOSEN: Cell<Option<Option<usize>>> = const { Cell::new(None) };
}

impl Counted {
    pub fn read(requests: &VecDeque<(Name, Vec<Key>)>) -> Counted {
        let is_on = measures::counts_slots() && !replicas::is_applying();
        let mut used = requests.iter().filter(|_| is_on);
        Counted {
            is_on,
            slot: used.find_map(|(name, request)| find_used(name, request)),
            head: count_line(requests.len()),
        }
    }

    pub fn note(&mut self, written: usize) {
        self.slot = self.slot.and(take_chosen().unwrap_or(self.slot));
        if let Some(slot) = self.slot {
            add(SENT, slot, (self.head + written) as u64);
        }
    }

    pub fn end(self) {
        choose(self.is_on.then_some(self.slot));
    }
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}

pub fn switch(is_on: bool) {
    IS_ON.store(is_on, Relaxed);
    measures::change_flag(SLOTS_COUNTED, is_on && cluster::is_on());
}

pub fn add(kind: usize, slot: usize, count: u64) {
    COUNTS[kind][slot].fetch_add(count, Relaxed);
}

pub fn read(slot: usize) -> [u64; 3] {
    let [spent, received, sent] = COUNTS.each_ref().map(|counts| counts[slot].load(Relaxed));
    [spent / 1000, received, sent]
}

pub fn forget(slots: impl Iterator<Item = usize>) {
    for slot in slots {
        COUNTS
            .iter()
            .for_each(|counts| counts[slot].store(0, Relaxed));
    }
}

pub fn choose(slot: Option<Option<usize>>) {
    CHOSEN.set(slot);
}

pub fn take_chosen() -> Option<Option<usize>> {
    CHOSEN.take()
}

pub fn find_used(name: &[u8], request: &[Key]) -> Option<usize> {
    let mut keys = commands::find_valid_keys(name, request)?;
    keys.next().map(|key| find_slot(key))
}

fn count_line(number: usize) -> usize {
    b"$\r\n".len() + number.checked_ilog10().unwrap_or(0) as usize + 1
}

pub fn find_length(request: &[Key]) -> usize {
    let words = request
        .iter()
        .map(|word| count_line(word.len()) + word.len() + 2);
    count_line(request.len()) + words.sum::<usize>()
}

pub fn add_request(slot: usize, spent: Duration, received: usize, sent: usize) {
    add(SPENT, slot, spent.as_nanos() as u64);
    add(RECEIVED, slot, received as u64);
    add(SENT, slot, sent as u64);
}
