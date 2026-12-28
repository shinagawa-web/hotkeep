use std::collections::BTreeSet;
use std::io::Write;
use std::mem;
use std::sync::atomic::Ordering::Relaxed;

use crate::hashes::{WRONG_COUNT, read_fields};
use crate::{
    CLOCK, Group, Hash, Item, Key, Locks, NEVER, Outcome, REMOVED_TOGETHER, SYNTAX_ERROR, Table,
    Value, WRONG_TYPE, allocated, change_expiry, change_group, change_stored, hash_key, keys,
    lists, now, read_expiry,
};

type Show<'a> = dyn FnMut(&[u8], &[u8]) -> Option<()> + 'a;

const MISSING: i64 = -2;
const WITHOUT_EXPIRY: i64 = -1;
const REFUSED: i64 = 0;
const CHANGED: i64 = 1;
const REMOVED: i64 = 2;

const EXPIRING_MEMORY: usize = 80;
const ORDER_MEMORY: usize = 34;

pub fn is_past(expiry: i64, now: i64) -> bool {
    expiry != NEVER && expiry <= now
}

#[derive(Clone)]
pub struct ExpiringHash {
    pub fields: Hash,
    times: Vec<i64>,
    order: BTreeSet<(i64, u32)>,
}

impl ExpiringHash {
    pub fn memory(&self) -> usize {
        let times = allocated(self.times.capacity() * size_of::<i64>());
        EXPIRING_MEMORY + self.fields.memory() + times + self.order.len() * ORDER_MEMORY
    }

    fn is_large(&self) -> bool {
        matches!(self.fields, Hash::Large(_))
    }

    fn first(&self) -> i64 {
        if self.is_large() {
            return self.order.first().map_or(NEVER, |(expiry, _)| *expiry);
        }
        let times = self.times.iter().copied();
        times.filter(|time| *time != NEVER).min().unwrap_or(NEVER)
    }

    fn first_expired(&self, now: i64) -> Option<usize> {
        if self.is_large() {
            let first = self.order.first().filter(|(expiry, _)| *expiry <= now);
            return first.map(|(_, position)| *position as usize);
        }
        self.times.iter().position(|time| is_past(*time, now))
    }

    fn last_expired(&self, now: i64) -> Option<i64> {
        if self.is_large() {
            let mut expired = self.order.range(..=(now, u32::MAX));
            return expired.next_back().map(|(expiry, _)| *expiry);
        }
        let times = self.times.iter().copied();
        times.filter(|time| is_past(*time, now)).max()
    }

    pub fn visit(&self, now: i64, show: &mut Show) -> Option<()> {
        let mut times = self.times.iter();
        let mut show_unexpired = |field: &[u8], value: &[u8]| {
            if is_past(*times.next()?, now) {
                return Some(());
            }
            show(field, value)
        };
        self.fields.visit(now, &mut show_unexpired)
    }

    fn has_ended(&self) -> bool {
        if self.is_large() {
            let last = self.order.last();
            return self.order.len() == self.times.len()
                && last.is_some_and(|(expiry, _)| *expiry <= now());
        }
        let now = now();
        self.times.iter().all(|time| is_past(*time, now))
    }

    fn change(&mut self, position: usize, expiry: i64) {
        let before = mem::replace(&mut self.times[position], expiry);
        if self.is_large() {
            self.order.remove(&(before, position as u32));
            if expiry != NEVER {
                self.order.insert((expiry, position as u32));
            }
        }
    }

    pub fn insert(&mut self, pair: &mut [Key; 2]) -> (usize, Option<Key>) {
        let was_large = self.is_large();
        let (position, replaced) = self.fields.insert(pair);
        if replaced.is_none() {
            if self.times.len() == self.times.capacity() {
                self.times.reserve_exact(self.times.len() / 4 + 1);
            }
            self.times.push(NEVER);
        }
        if self.is_large() && !was_large {
            let times = self.times.iter().copied().zip(0..);
            self.order = times.filter(|(time, _)| *time != NEVER).collect();
        }
        (position, replaced)
    }

    pub fn remove_at(&mut self, position: usize) -> Key {
        if self.is_large() {
            let last = self.times.len() - 1;
            let expiry = self.times[last];
            self.change(last, NEVER);
            self.times.swap_remove(position);
            if position < last {
                self.change(position, expiry);
            }
        } else {
            self.times.remove(position);
        }
        if self.times.len() < self.times.capacity() / 4 {
            self.times.shrink_to(self.times.len() * 2);
        }
        self.fields.remove_at(position)
    }
}

impl Hash {
    pub fn plain(&self) -> &Hash {
        match self {
            Hash::Expiring(expiring) => &expiring.fields,
            _ => self,
        }
    }

    pub fn expiry(&self, position: usize) -> i64 {
        match self {
            Hash::Expiring(expiring) => expiring.times[position],
            _ => NEVER,
        }
    }

    pub fn has_expired(&self, position: usize) -> bool {
        let expiry = self.expiry(position);
        expiry != NEVER && expiry <= now()
    }

    pub fn find_unexpired(&self, field: &[u8]) -> Option<usize> {
        let position = self.find(field)?;
        (!self.has_expired(position)).then_some(position)
    }

    pub fn reading_time(&self) -> i64 {
        match self {
            Hash::Expiring(_) => now(),
            _ => NEVER,
        }
    }

    pub fn find_all_unexpired(&self) -> Option<Vec<usize>> {
        let now = self.reading_time();
        let count = self.count_unexpired(now);
        let unexpired = (0..self.len()).filter(|place| !is_past(self.expiry(*place), now));
        (count < self.len()).then(|| unexpired.collect())
    }

    pub fn count_unexpired(&self, now: i64) -> usize {
        let expired = match self {
            Hash::Expiring(expiring) if is_past(expiring.first(), now) => {
                let times = expiring.times.iter();
                times.filter(|time| is_past(**time, now)).count()
            }
            _ => 0,
        };
        self.len() - expired
    }

    pub fn set(&mut self, pair: &mut [Key; 2], expiry: Option<i64>) -> (bool, Option<Key>) {
        let (position, replaced) = self.insert(pair);
        let is_new = replaced.is_none() || self.has_expired(position);
        if let Some(expiry) = expiry.or(is_new.then_some(NEVER)) {
            self.expire(position, expiry);
        }
        (is_new, replaced)
    }

    pub fn expire(&mut self, position: usize, expiry: i64) {
        if self.expiry(position) == expiry {
            return;
        }
        let mut expiring = match mem::take(self) {
            Hash::Expiring(expiring) => expiring,
            fields => Box::new(ExpiringHash {
                times: vec![NEVER; fields.len()],
                fields,
                order: BTreeSet::new(),
            }),
        };
        expiring.change(position, expiry);
        *self = if expiring.first() == NEVER {
            expiring.fields
        } else {
            Hash::Expiring(expiring)
        };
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
        self.expiring().map_or(NEVER, ExpiringHash::first)
    }

    pub fn has_ended(&self) -> bool {
        self.expiring().is_some_and(ExpiringHash::has_ended)
    }

    fn remove_expired(&mut self, now: i64, most: usize) -> Vec<Value> {
        let mut removed = Vec::new();
        while removed.len() < most
            && let Some(position) = self.expiring().and_then(|hash| hash.first_expired(now))
            && let Value::Group(group) = self
            && let Group::Hash(hash) = &mut **group
        {
            removed.push(Value::Text(hash.remove_at(position)));
        }
        removed
    }
}

impl Table {
    pub fn get_current(&mut self, hash: u64, key: &[u8]) -> Option<&Item> {
        let position = self.find(hash, key)?;
        let item = &self.rows.items[position];
        let first = item.value.first_expiry();
        if first != NEVER {
            let now = now();
            if first > now && item.expiry == NEVER {
                item.used.store(CLOCK.load(Relaxed), Relaxed);
                return self.rows.items.get(position);
            }
            if first <= now && item.is_present() {
                self.remove_fields(position, now, REMOVED_TOGETHER);
            }
        }
        self.item_at(position)
    }

    fn remove_fields(&mut self, position: usize, now: i64, most: usize) -> Vec<Value> {
        let item = &mut self.rows.items[position];
        let (memory, before) = (item.memory(), item.value.first_expiry());
        let expiring = item.value.expiring();
        let last = expiring.and_then(|hash| hash.last_expired(now));
        let removed = item.value.remove_expired(now, most);
        if let Some(last) = last {
            let key = item.key.clone();
            change_stored(memory, item.memory());
            let after = item.value.first_expiry();
            change_expiry(&mut self.field_expiries, &key, before, after);
            self.mark_expired(&key, last);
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
    change: impl Fn(&mut Hash, usize) -> i64,
) -> Option<Outcome<Vec<i64>>> {
    let changed = change_group(key, None, held, |group| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let results = fields.iter().map(|field| match hash.find_unexpired(field) {
            Some(position) => change(hash, position),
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
    let results = change(key, fields, held, |hash, position| {
        if !keys::allows(conditions, hash.expiry(position), expiry) {
            REFUSED
        } else if expiry <= now {
            hash.remove_at(position);
            REMOVED
        } else {
            hash.expire(position, expiry);
            CHANGED
        }
    })?;
    reply(results, replies)
}

pub fn persist(key: &[u8], words: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let results = match read_fields(words) {
        Ok(fields) => change(key, fields, held, |hash, position| {
            if hash.expiry(position) == NEVER {
                return WITHOUT_EXPIRY;
            }
            hash.expire(position, NEVER);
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
    lists::read_fields(key, held, replies, |hash, replies| {
        let positions = fields.iter().map(|field| hash.find_unexpired(field));
        let times = positions.map(|position| match position.map(|place| hash.expiry(place)) {
            None => MISSING,
            Some(NEVER) => WITHOUT_EXPIRY,
            Some(expiry) if in_milliseconds => (expiry - start).max(0),
            Some(expiry) => ((expiry - start).max(0) / 500 + 1) / 2,
        });
        reply(Ok(times.collect()), replies)
    })
}
