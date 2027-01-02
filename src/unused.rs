use std::cell::RefCell;
use std::collections::BTreeSet;

use crate::measures::{SAMPLES, SETTINGS, time_event};
use crate::{
    ALL_KEYS, DATA, ENDING, FILLED, Filled, Item, SHARDS, choose_filled, find_table, takes_all,
};

const KEPT: usize = 16;

pub type Candidate = (i64, usize, usize);

struct Pool {
    policy: u8,
    best: BTreeSet<Candidate>,
}

thread_local! {
    static POOL: RefCell<Pool> = const {
        RefCell::new(Pool {
            policy: ALL_KEYS,
            best: BTreeSet::new(),
        })
    };
}

impl Pool {
    fn follow(&mut self, policy: u8) {
        if self.policy != policy {
            self.policy = policy;
            self.best.clear();
        }
    }

    fn shorten(&mut self) {
        while self.best.len() > KEPT {
            self.best.pop_last();
        }
    }

    fn fill(&mut self) {
        let filled = [&ENDING, &FILLED][usize::from(takes_all(self.policy))];
        for (database, filled) in filled.iter().enumerate() {
            if DATA[database].get().is_some() {
                self.look_in(database, filled);
            }
        }
    }

    fn look_in(&mut self, database: usize, filled: &Filled) {
        let wanted = SETTINGS[SAMPLES].get() as usize;
        let mut seen = 0;
        for _ in 0..wanted {
            if seen < wanted {
                seen += self.look_at_one(database, filled, wanted).unwrap_or(0);
            }
        }
    }

    fn look_at_one(&mut self, database: usize, filled: &Filled, wanted: usize) -> Option<usize> {
        let number = database * SHARDS + choose_filled(filled)?;
        let mut table = find_table(number)?.try_lock()?;
        let seen = table.sample(self.policy, wanted, &mut self.best);
        self.shorten();
        Some(seen)
    }

    fn remove_best(&mut self) -> Option<Item> {
        let mut removed = None;
        while removed.is_none() {
            let (rank, number, position) = self.best.pop_first()?;
            let mut table = find_table(number)?.try_lock()?;
            removed = table.remove_sample(rank, position, self.policy);
        }
        removed
    }
}

pub fn remove(policy: u8) {
    POOL.with_borrow_mut(|pool| {
        pool.follow(policy);
        pool.fill();
        time_event("eviction-del", || drop(pool.remove_best()))
    });
}
