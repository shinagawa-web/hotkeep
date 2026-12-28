use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::mem;

use crate::hashes::{WRONG_COUNT, read_fields};
use crate::{
    EXPIRY_MEMORY, Group, HASH_MEMORY, Hash, Item, Key, Locks, NEVER, Outcome, REMOVED_TOGETHER,
    SYNTAX_ERROR, Table, Value, WRONG_TYPE, allocated, change_expiry, change_group, change_stored,
    hash_key, keys, lists, now, read_expiry,
};

const MISSING: i64 = -2;
const WITHOUT_EXPIRY: i64 = -1;
const REFUSED: i64 = 0;
const CHANGED: i64 = 1;
const REMOVED: i64 = 2;

#[derive(Clone, Default)]
pub struct ExpiringHash {
    pub fields: Hash,
    times: BTreeMap<Key, i64>,
    order: BTreeSet<(i64, Key)>,
    counts: BTreeMap<i64, usize>,
    memory: usize,
}

impl ExpiringHash {
    pub fn memory(&self) -> usize {
        HASH_MEMORY + self.fields.memory() + self.memory
    }

    pub fn get(&self, field: &[u8]) -> Option<&[u8]> {
        let value = self.fields.get(field);
        value.filter(|_| !self.has_expired(field))
    }

    fn has_expired(&self, field: &[u8]) -> bool {
        let expiry = self.times.get(field);
        expiry.is_some_and(|expiry| *expiry <= now())
    }

    fn remove_if_expired(&mut self, field: &[u8]) {
        if self.has_expired(field) {
            self.fields.remove(field);
            self.change(field, NEVER);
        }
    }

    fn change(&mut self, field: &[u8], expiry: i64) {
        let before = if expiry == NEVER {
            self.times.remove(field)
        } else {
            self.times.insert(field.into(), expiry)
        };
        let before = before.unwrap_or(NEVER);
        change_expiry(&mut self.order, field, before, expiry);
        if expiry != NEVER {
            *self.counts.entry(expiry).or_default() += 1;
        }
        if let Some(count) = self.counts.get_mut(&before) {
            *count -= 1;
            if *count == 0 {
                self.counts.remove(&before);
            }
        }
        let memory = 3 * EXPIRY_MEMORY + 2 * allocated(field.len());
        self.memory += memory * usize::from(expiry != NEVER);
        self.memory -= memory * usize::from(before != NEVER);
    }
}

impl Hash {
    pub fn plain(&self) -> &Hash {
        match self {
            Hash::Expiring(expiring) => &expiring.fields,
            _ => self,
        }
    }

    pub fn expiry(&self, field: &[u8]) -> Option<i64> {
        self.get(field)?;
        Some(match self {
            Hash::Expiring(expiring) => expiring.times.get(field).copied().unwrap_or(NEVER),
            _ => NEVER,
        })
    }

    pub fn count_unexpired(&self) -> usize {
        let expired = match self {
            Hash::Expiring(expiring) => expiring
                .counts
                .range(..=now())
                .map(|(_, count)| count)
                .sum(),
            _ => 0,
        };
        self.len() - expired
    }

    pub fn remove_if_expired(&mut self, field: &[u8]) {
        if let Hash::Expiring(expiring) = self {
            expiring.remove_if_expired(field);
        }
    }

    pub fn expire(&mut self, field: &[u8], expiry: i64) {
        let mut expiring = match mem::take(self) {
            Hash::Expiring(expiring) => expiring,
            fields => Box::new(ExpiringHash {
                fields,
                ..ExpiringHash::default()
            }),
        };
        expiring.change(field, expiry);
        *self = Hash::Expiring(expiring);
    }

    pub fn forget_expiry(&mut self, field: &[u8]) {
        if let Hash::Expiring(expiring) = self {
            expiring.remove_if_expired(field);
            expiring.change(field, NEVER);
            if expiring.order.is_empty() {
                let fields = mem::take(&mut expiring.fields);
                *self = fields;
            }
        }
    }

    fn first_expired(&self, now: i64) -> Option<Key> {
        let Hash::Expiring(expiring) = self else {
            return None;
        };
        let first = expiring.order.first();
        first
            .filter(|(expiry, _)| *expiry <= now)
            .map(|(_, field)| field.clone())
    }
}

impl Value {
    fn expiring(&self) -> Option<&ExpiringHash> {
        match self {
            Value::Group(group) if let Group::Hash(Hash::Expiring(expiring)) = &**group => {
                Some(expiring)
            }
            _ => None,
        }
    }

    pub fn first_expiry(&self) -> i64 {
        let first = self.expiring().and_then(|expiring| expiring.order.first());
        first.map_or(NEVER, |(expiry, _)| *expiry)
    }

    pub fn has_ended(&self) -> bool {
        self.expiring().is_some_and(|expiring| {
            let last = expiring.order.last();
            expiring.order.len() == expiring.fields.len()
                && last.is_some_and(|(expiry, _)| *expiry <= now())
        })
    }

    fn remove_expired(&mut self, now: i64, most: usize) -> Vec<Value> {
        let mut removed = Vec::new();
        if let Value::Group(group) = self
            && let Group::Hash(hash) = &mut **group
        {
            while removed.len() < most
                && let Some(field) = hash.first_expired(now)
            {
                if let Hash::Expiring(expiring) = hash {
                    removed.extend(expiring.fields.remove(&field).map(Value::Text));
                }
                hash.forget_expiry(&field);
            }
        }
        removed
    }
}

impl Table {
    pub fn get_current(&mut self, hash: u64, key: &[u8], most: usize) -> Option<&Item> {
        let position = self.find(hash, key)?;
        let item = &self.rows.items[position];
        if item.value.first_expiry() != NEVER {
            let now = now();
            if item.is_present() {
                self.remove_fields(position, now, most);
            }
        }
        self.item_at(position)
    }

    fn remove_fields(&mut self, position: usize, now: i64, most: usize) -> Vec<Value> {
        let item = &mut self.rows.items[position];
        let (memory, before) = (item.memory(), item.value.first_expiry());
        let removed = item.value.remove_expired(now, most);
        if !removed.is_empty() {
            let key = item.key.clone();
            change_stored(memory, item.memory());
            let after = item.value.first_expiry();
            change_expiry(&mut self.field_expiries, &key, before, after);
            self.mark_changed(&key);
        }
        removed
    }

    pub fn remove_expired_fields(&mut self, now: i64) -> Vec<Value> {
        let mut removed = Vec::new();
        while removed.len() < REMOVED_TOGETHER
            && let Some((_, key)) = self.field_expiries.first()
            && let Some(position) = self.find(hash_key(key), key)
            && self.rows.items[position].value.first_expiry() <= now
        {
            if self.rows.items[position].is_present() {
                let most = REMOVED_TOGETHER - removed.len();
                removed.extend(self.remove_fields(position, now, most));
            } else {
                removed.push(self.remove_at(position).value);
            }
        }
        removed
    }

    pub fn remove_ended_hashes(&mut self, now: i64) -> Vec<Item> {
        let due = self.field_expiries.range(..(now + 1, Key::default()));
        let due = due.map(|(_, key)| key.clone()).collect::<Vec<_>>();
        let ended = due.iter().filter_map(|key| {
            let position = self.find_expired(hash_key(key), key)?;
            Some(self.remove_at(position))
        });
        ended.collect()
    }
}

fn change(
    key: &[u8],
    fields: &[Key],
    held: &mut Locks,
    change: impl Fn(&mut Hash, &[u8], i64) -> i64,
) -> Option<Outcome<Vec<i64>>> {
    let changed = change_group(key, None, held, |group| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let results = fields.iter().map(|field| match hash.expiry(field) {
            Some(before) => change(hash, field, before),
            None => MISSING,
        });
        let results = results.collect::<Vec<_>>();
        let is_changed = results.iter().any(|result| *result > REFUSED);
        Ok((results, is_changed))
    })?;
    Some(changed.map(|results| results.unwrap_or_else(|| vec![MISSING; fields.len()])))
}

fn reply(results: Outcome<Vec<i64>>, replies: &mut Vec<u8>) -> Option<()> {
    match results {
        Ok(results) => {
            write!(replies, "*{}\r\n", results.len()).ok()?;
            for result in results {
                write!(replies, ":{result}\r\n").ok()?;
            }
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn expire(
    name: &[u8],
    key: &[u8],
    time: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let mut places = words[..words.len() - 1].iter();
    let Some(place) = places.position(|word| word.eq_ignore_ascii_case(b"FIELDS")) else {
        return reply(Err(WRONG_COUNT), replies);
    };
    let (options, fields) = words.split_at(place);
    if let Some(option) = keys::find_unknown(options) {
        return keys::refuse_option(option, replies);
    }
    let conflict = keys::find_conflict(options).map_or(Ok(()), Err);
    let fields = match conflict.and_then(|()| read_fields(fields)) {
        Ok(fields) => fields,
        Err(error) => return reply(Err(error), replies),
    };
    let now = now();
    let (unit, start, command) = match name {
        b"HEXPIRE" => (1000, now, "hexpire"),
        b"HPEXPIRE" => (1, now, "hpexpire"),
        b"HEXPIREAT" => (1000, 0, "hexpireat"),
        _ => (1, 0, "hpexpireat"),
    };
    let expiry = match read_expiry(time, unit, start, 0, command) {
        Ok(expiry) => expiry,
        Err(error) => {
            replies.extend(error.into_bytes());
            return Some(());
        }
    };
    let conditions = keys::read_conditions(options);
    let results = change(key, fields, held, |hash, field, before| {
        if !keys::allows(conditions, before, expiry) {
            REFUSED
        } else if expiry <= now {
            hash.remove(field);
            REMOVED
        } else {
            hash.expire(field, expiry);
            CHANGED
        }
    })?;
    reply(results, replies)
}

pub fn persist(key: &[u8], words: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let results = match read_fields(words) {
        Ok(fields) => change(key, fields, held, |hash, field, before| {
            if before == NEVER {
                return WITHOUT_EXPIRY;
            }
            hash.forget_expiry(field);
            CHANGED
        })?,
        Err(error) => Err(error),
    };
    reply(results, replies)
}

pub fn show(
    name: &[u8],
    key: &[u8],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let fields = match read_fields(words) {
        Ok(fields) => fields,
        Err(WRONG_COUNT) => return reply(Err(SYNTAX_ERROR), replies),
        Err(error) => return reply(Err(error), replies),
    };
    let start = if name.ends_with(b"TTL") { now() } else { 0 };
    let in_milliseconds = name.starts_with(b"HP");
    lists::read_fields(key, REMOVED_TOGETHER, held, replies, |hash, replies| {
        let times = fields.iter().map(|field| match hash.expiry(field) {
            None => MISSING,
            Some(NEVER) => WITHOUT_EXPIRY,
            Some(expiry) if in_milliseconds => (expiry - start).max(0),
            Some(expiry) => ((expiry - start).max(0) / 500 + 1) / 2,
        });
        reply(Ok(times.collect()), replies)
    })
}
