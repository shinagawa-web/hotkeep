use std::collections::BTreeSet;
use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::{DATA, Key, Locks, REQUEST_LIMIT, Table, find_shard, hash_key, lock_shard};

const WATCH_MEMORY: u64 = 256;

pub type Mark = Arc<AtomicBool>;

#[derive(Default)]
pub struct Watching {
    changed: Mark,
    keys: BTreeSet<Key>,
    memory: u64,
}

impl Watching {
    pub fn add(&mut self, keys: &mut [Key]) -> Option<()> {
        for key in keys {
            if self.keys.contains(key) {
                continue;
            }
            self.memory += key.len() as u64 * 2 + WATCH_MEMORY;
            (self.memory <= REQUEST_LIMIT).then_some(())?;
            let hash = hash_key(key);
            let mut table = DATA[find_shard(hash)].0.lock().ok()?;
            table.get_current(hash, key);
            let expired = table.find_expired(hash, key);
            let removed = expired.map(|position| table.remove_at(position));
            let marks = table.watched.entry(key.clone()).or_default();
            marks.push(self.changed.clone());
            drop(table);
            drop(removed);
            self.keys.insert(mem::take(key));
        }
        Some(())
    }

    pub fn shards(&self) -> impl Iterator<Item = usize> {
        self.keys.iter().map(|key| find_shard(hash_key(key)))
    }

    pub fn end(&mut self, held: &mut Locks) -> Option<bool> {
        let mut expired = false;
        for key in mem::take(&mut self.keys) {
            let hash = hash_key(&key);
            let mut table = lock_shard(hash, held)?;
            table.get_current(hash, &key);
            expired |= table.find_expired(hash, &key).is_some();
            if let Some(marks) = table.watched.get_mut(&key) {
                marks.retain(|mark| !Arc::ptr_eq(mark, &self.changed));
                if marks.is_empty() {
                    table.watched.remove(&key);
                }
            }
        }
        self.memory = 0;
        Some(self.changed.swap(false, Relaxed) || expired)
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.end(&mut Locks::new());
    }
}

impl Table {
    pub fn find_expired(&self, hash: u64, key: &[u8]) -> Option<usize> {
        let position = self.find(hash, key)?;
        (!self.rows.items[position].is_present()).then_some(position)
    }

    pub fn mark_changed(&mut self, key: &[u8]) {
        if !self.watched.is_empty() {
            for mark in self.watched.remove(key).unwrap_or_default() {
                mark.store(true, Relaxed);
            }
        }
    }
}
