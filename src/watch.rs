use std::collections::BTreeSet;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use crate::{
    CHANGES, Key, Locks, REQUEST_LIMIT, SHARDS, Table, copies, events, find_shard, find_table,
    hash_key, hold, lock_table, now, replicas, scripts, slot_moves, tracking,
};

const WATCH_MEMORY: u64 = 256;

pub type Mark = (Arc<AtomicBool>, i64);

#[derive(Default)]
pub struct Watched {
    changed: Arc<AtomicBool>,
    keys: Mutex<BTreeSet<(usize, Key)>>,
}

#[derive(Default)]
pub struct Watching {
    pub watched: Arc<Watched>,
    count: usize,
    memory: u64,
}

impl Watched {
    pub fn add_to(&self, all: &mut BTreeSet<(usize, Key)>) -> bool {
        let keys = hold(&self.keys);
        let is_watching = !keys.is_empty() && !self.changed.load(Relaxed);
        if is_watching {
            all.extend(keys.iter().cloned());
        }
        is_watching
    }
}

impl Watching {
    pub fn add(&mut self, database: usize, keys: &mut [Key]) -> Option<()> {
        for key in keys {
            let hash = hash_key(key);
            let number = database * SHARDS + find_shard(hash);
            let watched = (number, mem::take(key));
            if hold(&self.watched.keys).contains(&watched) {
                continue;
            }
            let key = &watched.1;
            self.memory += key.len() as u64 * 2 + WATCH_MEMORY;
            (self.memory <= REQUEST_LIMIT).then_some(())?;
            let table = find_table(number)?.wait();
            if scripts::REFUSED.take() {
                self.watched.changed.store(true, Relaxed);
                continue;
            }
            let mut table = table?;
            let start = now();
            let marks = table.watched.entry(key.clone()).or_default();
            marks.push((self.watched.changed.clone(), start));
            drop(table);
            hold(&self.watched.keys).insert(watched);
            self.count += 1;
        }
        Some(())
    }

    pub fn memory(&self) -> u64 {
        self.memory
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn shards(&self) -> Vec<usize> {
        let keys = hold(&self.watched.keys);
        keys.iter().map(|(number, _)| *number).collect()
    }

    pub fn end(&mut self, held: &mut Locks) -> Option<bool> {
        let mut expired = false;
        let keys = mem::take(&mut *hold(&self.watched.keys));
        self.count = 0;
        for (number, key) in keys {
            let hash = hash_key(&key);
            let mut table = lock_table(number, held)?;
            let position = table.find_expired(hash, &key);
            let expiry = position.map(|position| table.rows.items[position].expiry());
            if let Some(marks) = table.watched.get_mut(&key) {
                let mut own = marks
                    .iter()
                    .filter(|(mark, _)| Arc::ptr_eq(mark, &self.watched.changed));
                let is_new = |start| expiry.is_some_and(|expiry| expiry > start);
                expired |= own.any(|(_, start)| is_new(*start));
                marks.retain(|(mark, _)| !Arc::ptr_eq(mark, &self.watched.changed));
                if marks.is_empty() {
                    table.watched.remove(&key);
                }
            }
        }
        self.memory = 0;
        Some(self.watched.changed.swap(false, Relaxed) || expired)
    }
}

pub fn count_changes(shard: usize, count: i64) {
    CHANGES[shard].fetch_add(count as u64, Relaxed);
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.end(&mut Locks::default());
    }
}

impl Table {
    pub fn find_expired(&self, hash: u64, key: &[u8]) -> Option<usize> {
        let position = self.find(hash, key)?;
        (!self.rows.items[position].is_unexpired()).then_some(position)
    }

    pub fn has_only_removed(&self) -> bool {
        let is_removed = |key: &Key| self.find(hash_key(key), key).is_none();
        self.dirty.iter().all(is_removed)
    }

    #[inline(always)]
    pub fn note_dirty(&mut self, key: &[u8]) {
        slot_moves::note_change(self.number, key);
        if replicas::are_there() && !copies::is_beside(self.number / SHARDS) {
            self.dirty.insert(key.into());
        }
    }

    pub fn note_ended(&mut self, key: &[u8], fields: Vec<Key>) {
        if replicas::are_there() && !copies::is_beside(self.number / SHARDS) {
            self.ended.push((key.into(), fields));
        }
    }

    pub fn count_changes(&self, count: i64) {
        count_changes(self.number % SHARDS, count);
    }

    pub fn mark_changed(&mut self, key: &[u8]) {
        self.mark_changes(key, 1);
    }

    pub fn mark_changes(&mut self, key: &[u8], count: usize) {
        self.count_changes(count as i64);
        self.note_dirty(key);
        events::note_change(self.number, key);
        tracking::note_change(self.number, key);
        if !self.watched.is_empty() {
            for (mark, _) in self.watched.remove(key).unwrap_or_default() {
                mark.store(true, Relaxed);
            }
        }
    }

    pub fn mark_removed(&mut self, key: &[u8], expiry: i64) {
        self.count_changes(1);
        self.note_dirty(key);
        self.mark_expired(key, expiry);
        tracking::without_client(|| tracking::note_change(self.number, key));
    }

    pub fn mark_expired(&self, key: &[u8], last: i64) {
        let marks = self.watched.get(key).into_iter().flatten();
        for (mark, _) in marks.filter(|(_, start)| *start < last) {
            mark.store(true, Relaxed);
        }
    }
}
