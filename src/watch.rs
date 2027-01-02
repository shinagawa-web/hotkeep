use std::collections::BTreeSet;
use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::{
    CHANGES, Key, Locks, NEVER, REQUEST_LIMIT, SHARDS, Table, copies, events, find_shard,
    find_table, hash_key, lock_table, now, replicas, scripts,
};

const WATCH_MEMORY: u64 = 256;

pub type Mark = (Arc<AtomicBool>, i64);

#[derive(Default)]
pub struct Watching {
    changed: Arc<AtomicBool>,
    keys: BTreeSet<(usize, Key)>,
    memory: u64,
}

impl Watching {
    pub fn add(&mut self, database: usize, keys: &mut [Key]) -> Option<()> {
        for key in keys {
            let hash = hash_key(key);
            let number = database * SHARDS + find_shard(hash);
            let watched = (number, mem::take(key));
            if self.keys.contains(&watched) {
                continue;
            }
            let key = &watched.1;
            self.memory += key.len() as u64 * 2 + WATCH_MEMORY;
            (self.memory <= REQUEST_LIMIT).then_some(())?;
            let table = find_table(number)?.wait();
            if scripts::REFUSED.take() {
                self.changed.store(true, Relaxed);
                continue;
            }
            let mut table = table?;
            let start = now();
            table.end_fields(hash, key);
            let ended = table.find_expired(hash, key);
            let ended = ended.filter(|position| table.rows.items[*position].is_unexpired());
            let ended = ended.filter(|_| !replicas::leaves_ended());
            let removed = ended.map(|position| table.remove_at(position));
            let marks = table.watched.entry(key.clone()).or_default();
            marks.push((self.changed.clone(), start));
            drop(table);
            drop(removed);
            self.keys.insert(watched);
        }
        Some(())
    }

    pub fn count(&self) -> usize {
        self.keys.len()
    }

    pub fn shards(&self) -> impl Iterator<Item = usize> {
        self.keys.iter().map(|(number, _)| *number)
    }

    pub fn end(&mut self, held: &mut Locks) -> Option<bool> {
        let mut expired = false;
        for (number, key) in mem::take(&mut self.keys) {
            let hash = hash_key(&key);
            let mut table = lock_table(number, held)?;
            table.end_fields(hash, &key);
            let position = table.find_expired(hash, &key);
            let expiry = position.map(|position| table.rows.items[position].expiry());
            if let Some(marks) = table.watched.get_mut(&key) {
                let mut own = marks
                    .iter()
                    .filter(|(mark, _)| Arc::ptr_eq(mark, &self.changed));
                let is_new = |start| expiry.is_some_and(|expiry| expiry == NEVER || expiry > start);
                expired |= own.any(|(_, start)| is_new(*start));
                marks.retain(|(mark, _)| !Arc::ptr_eq(mark, &self.changed));
                if marks.is_empty() {
                    table.watched.remove(&key);
                }
            }
        }
        self.memory = 0;
        Some(self.changed.swap(false, Relaxed) || expired)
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
        (!self.rows.items[position].is_present()).then_some(position)
    }

    pub fn note_dirty(&mut self, key: &[u8]) {
        if replicas::are_there() && !copies::is_beside(self.number / SHARDS) {
            self.dirty.insert(key.into());
        }
    }

    pub fn note_ended(&mut self, key: &[u8], fields: Vec<Key>) {
        if replicas::are_there() && !copies::is_beside(self.number / SHARDS) {
            self.ended.push((key.into(), fields));
        }
    }

    pub fn note_replaced(&mut self, found: Option<usize>, key: &[u8]) {
        if found.is_some_and(|position| self.rows.items[position].value().has_ended()) {
            self.note_ended(key, Vec::new());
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
    }

    pub fn mark_expired(&self, key: &[u8], last: i64) {
        let marks = self.watched.get(key).into_iter().flatten();
        for (mark, _) in marks.filter(|(_, start)| *start < last) {
            mark.store(true, Relaxed);
        }
    }
}
