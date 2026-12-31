use std::collections::BTreeSet;
use std::mem;
use std::sync::atomic::Ordering::Relaxed;

use crate::hashes::{WRONG_COUNT, read_fields};
use crate::replicas::field_time;
use crate::{
    Group, Hash, Item, Key, Locks, NEVER, Outcome, REMOVED_TOGETHER, SYNTAX_ERROR, Table, Value,
    WRONG_TYPE, allocated, change_group_at, change_stored, fitting, keys, lists, now, read_expiry,
    replicas, write_integer,
};

type Show<'a> = dyn FnMut(&[u8], &[u8]) -> Option<()> + 'a;

const MISSING: i64 = -2;
const WITHOUT_EXPIRY: i64 = -1;
const REFUSED: i64 = 0;
const CHANGED: i64 = 1;
const REMOVED: i64 = 2;

const EXPIRING_MEMORY: usize = 80;
const ORDER_MEMORY: usize = 26;

pub fn is_past(expiry: i64, now: i64) -> bool {
    expiry != NEVER && expiry <= now
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Due {
    high: i32,
    low: u32,
    position: u32,
}

impl Due {
    fn new(expiry: i64, position: usize) -> Due {
        Due {
            high: (expiry >> 32) as i32,
            low: expiry as u32,
            position: position as u32,
        }
    }

    fn expiry(self) -> i64 {
        i64::from(self.high) << 32 | i64::from(self.low)
    }
}

fn change_due(order: &mut BTreeSet<Due>, position: usize, before: i64, after: i64) {
    if before == after {
        return;
    }
    if before != NEVER {
        order.remove(&Due::new(before, position));
    }
    if after != NEVER {
        order.insert(Due::new(after, position));
    }
}

#[derive(Clone)]
pub struct ExpiringHash {
    pub fields: Hash,
    times: Vec<i64>,
    order: BTreeSet<Due>,
}

impl ExpiringHash {
    pub fn memory(&self) -> usize {
        let times = allocated(self.times.capacity() * size_of::<i64>());
        EXPIRING_MEMORY + self.fields.memory() + times + self.order.len() * ORDER_MEMORY
    }

    fn first(&self) -> i64 {
        self.order.first().map_or(NEVER, |due| due.expiry())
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

    fn change(&mut self, position: usize, expiry: i64) {
        let before = mem::replace(&mut self.times[position], expiry);
        change_due(&mut self.order, position, before, expiry);
    }

    pub fn insert(&mut self, pair: &mut [Key; 2]) -> (usize, Option<Key>) {
        let (position, replaced) = self.fields.insert(pair);
        if replaced.is_none() {
            if self.times.len() == self.times.capacity() {
                let count = self.times.len();
                let room = fitting::<i64>(count + count / 8 + 1);
                self.times.reserve_exact(room - count);
            }
            self.times.push(NEVER);
        }
        (position, replaced)
    }

    pub fn remove_at(&mut self, position: usize) -> Key {
        let last = self.times.len() - 1;
        let moved = self.times[last];
        let expiry = self.times.swap_remove(position);
        change_due(&mut self.order, position, expiry, moved);
        change_due(&mut self.order, last, moved, NEVER);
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
            Hash::Timed(packed) => packed.times().nth(position).unwrap_or(NEVER),
            Hash::Expiring(expiring) => expiring.times[position],
            _ => NEVER,
        }
    }

    pub fn find_unexpired(&self, field: &[u8], now: i64) -> Option<usize> {
        let position = self.find(field)?;
        (!is_past(self.expiry(position), now)).then_some(position)
    }

    pub fn reading_time(&self) -> i64 {
        match self {
            Hash::Timed(_) | Hash::Expiring(_) => field_time(),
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
            Hash::Timed(packed) => packed.times().filter(|time| is_past(*time, now)).count(),
            Hash::Expiring(expiring) if is_past(expiring.first(), now) => {
                let times = expiring.times.iter();
                times.filter(|time| is_past(**time, now)).count()
            }
            _ => 0,
        };
        self.len() - expired
    }

    pub fn set(
        &mut self,
        pair: &mut [Key; 2],
        expiry: Option<i64>,
        now: i64,
    ) -> (bool, Option<Key>) {
        let (position, replaced) = self.insert(pair);
        let is_new = replaced.is_none() || is_past(self.expiry(position), now);
        if let Some(expiry) = expiry.or(is_new.then_some(NEVER)) {
            self.expire(position, expiry);
        }
        (is_new, replaced)
    }

    pub fn keep_times(&mut self, times: Vec<i64>) {
        let order = times.iter().enumerate().filter(|(_, time)| **time != NEVER);
        *self = Hash::Expiring(Box::new(ExpiringHash {
            order: order.map(|(place, time)| Due::new(*time, place)).collect(),
            times,
            fields: mem::take(self),
        }));
    }

    pub fn expire(&mut self, position: usize, expiry: i64) {
        if self.expiry(position) == expiry {
            return;
        }
        match self {
            Hash::Small(packed) if packed.is_short() => {
                packed.add_times(packed.len() / 2);
                *self = Hash::Timed(Box::new(mem::take(packed)));
            }
            Hash::Small(_) => {
                self.enlarge();
                self.keep_times(vec![NEVER; self.len()]);
            }
            Hash::Large(large) => {
                let times = vec![NEVER; large.fields.items.len()];
                self.keep_times(times);
            }
            _ => {}
        }
        if let Hash::Timed(packed) = self {
            packed.set_time(position, expiry);
        } else if let Hash::Expiring(expiring) = self {
            expiring.change(position, expiry);
        }
        self.leave_times();
    }

    pub fn leave_times(&mut self) {
        match self {
            Hash::Timed(packed) if packed.times().all(|time| time == NEVER) => {
                let count = packed.len() / 3;
                packed.remove(count * 2, count);
                *self = Hash::Small(mem::take(&mut **packed));
            }
            Hash::Expiring(expiring) if expiring.order.is_empty() => {
                *self = mem::take(&mut expiring.fields);
            }
            _ => {}
        }
    }

    fn first(&self) -> i64 {
        match self {
            Hash::Timed(packed) => {
                let times = packed.times().filter(|time| *time != NEVER);
                times.min().unwrap_or(NEVER)
            }
            Hash::Expiring(expiring) => expiring.first(),
            _ => NEVER,
        }
    }

    fn first_expired(&self, now: i64) -> Option<usize> {
        match self {
            Hash::Timed(packed) => packed.times().position(|time| is_past(time, now)),
            Hash::Expiring(expiring) => {
                let expired = expiring.order.range(..Due::new(now + 1, 0)).next_back();
                expired.map(|due| due.position as usize)
            }
            _ => None,
        }
    }

    fn last_expired(&self, now: i64) -> Option<i64> {
        let mut last = None;
        if let Hash::Timed(packed) = self {
            last = packed.times().filter(|time| is_past(*time, now)).max();
        } else if let Hash::Expiring(expiring) = self {
            let expired = expiring.order.range(..Due::new(now + 1, 0)).next_back();
            last = expired.map(|due| due.expiry());
        }
        last
    }

    fn name_expired(&self, now: i64, most: usize) -> Vec<Key> {
        let expired: Vec<_> = match self {
            Hash::Expiring(expiring) => {
                let expired = expiring.order.range(..Due::new(now + 1, 0)).take(most);
                expired.map(|due| due.position as usize).collect()
            }
            _ => {
                let places = 0..self.len();
                places
                    .filter(|place| is_past(self.expiry(*place), now))
                    .collect()
            }
        };
        let expired = expired.into_iter();
        expired
            .filter_map(|place| Some(self.pair(place)?.0.into()))
            .collect()
    }

    fn remove_past(&mut self, now: i64) -> usize {
        let Hash::Timed(packed) = self else {
            return 0;
        };
        let kept = packed.without_past(now);
        let removed = (packed.len() - kept.len()) / 3;
        **packed = kept;
        self.leave_times();
        removed
    }

    pub fn has_ended(&self, now: impl FnOnce() -> i64) -> bool {
        match self {
            Hash::Timed(packed) => {
                let now = now();
                packed.times().all(|time| is_past(time, now))
            }
            Hash::Expiring(expiring) => {
                let last = expiring.order.last();
                expiring.order.len() == expiring.times.len()
                    && last.is_some_and(|due| due.expiry() <= now())
            }
            _ => false,
        }
    }
}

impl Value {
    pub fn hash(&self) -> Option<&Hash> {
        match self {
            Value::Group(group) if let Group::Hash(hash) = &**group => Some(hash),
            _ => None,
        }
    }

    pub fn first_expiry(&self) -> i64 {
        self.hash().map_or(NEVER, Hash::first)
    }

    pub fn has_ended(&self) -> bool {
        self.hash().is_some_and(|hash| hash.has_ended(field_time))
    }

    fn remove_named(&mut self, names: &[Key]) -> Vec<Value> {
        let mut removed = Vec::new();
        if let Value::Group(group) = self
            && let Group::Hash(hash) = &mut **group
        {
            let texts = names.iter().filter_map(|name| hash.remove(name, NEVER));
            removed.extend(texts.map(Value::Text));
        }
        removed
    }

    fn remove_expired(&mut self, now: i64, most: usize) -> Vec<Value> {
        let mut removed = Vec::new();
        if let Value::Group(group) = self
            && let Group::Hash(hash) = &mut **group
        {
            removed.resize_with(hash.remove_past(now), || Value::Text(Key::default()));
        }
        while removed.len() < most
            && let Some(position) = self.hash().and_then(|hash| hash.first_expired(now))
            && let Value::Group(group) = self
            && let Group::Hash(hash) = &mut **group
        {
            removed.push(Value::Text(hash.remove_at(position)));
        }
        removed
    }
}

impl Table {
    pub fn end_fields(&mut self, hash: u64, key: &[u8]) {
        if replicas::is_following() {
            return;
        }
        let used = self.look_at(key).map(|item| item.used.load(Relaxed));
        if let Some((item, used)) = self.get_current(hash, key).zip(used) {
            item.used.store(used, Relaxed);
        }
    }

    pub fn get_current(&mut self, hash: u64, key: &[u8]) -> Option<&Item> {
        let (position, _) = self.find_current(hash, key, None)?;
        self.rows.items.get(position)
    }

    pub fn find_current(
        &mut self,
        hash: u64,
        key: &[u8],
        time: Option<i64>,
    ) -> Option<(usize, i64)> {
        let position = self.find(hash, key)?;
        let item = &self.rows.items[position];
        let first = item.value.first_expiry();
        let mut time_read = NEVER;
        if first != NEVER {
            let now = time.unwrap_or_else(field_time);
            time_read = now;
            if first > now && item.expiry() == NEVER {
                item.mark_used();
                return Some((position, now));
            }
            if first <= now && item.is_present() {
                let most = [REMOVED_TOGETHER, usize::MAX][usize::from(replicas::are_there())];
                self.remove_fields(position, now, most);
            }
        }
        self.item_at(position).map(|_| (position, time_read))
    }

    fn remove_fields(&mut self, position: usize, now: i64, most: usize) -> Vec<Value> {
        let item = &mut self.rows.items[position];
        let (memory, before) = (item.memory(), item.value.first_expiry());
        let hash = item.value.hash();
        let last = hash.and_then(|hash| hash.last_expired(now));
        let is_told = replicas::are_there() && !self.dirty.contains(&item.key);
        let names = hash.filter(|_| is_told);
        let names = names.map_or(Vec::new(), |hash| hash.name_expired(now, most));
        let removed = if is_told {
            item.value.remove_named(&names)
        } else {
            item.value.remove_expired(now, most)
        };
        if let Some(last) = last {
            let key = item.key.clone();
            change_stored(memory, item.memory());
            let after = item.value.first_expiry();
            self.change_field_end(position, before, after);
            self.mark_expired(&key, last);
            if is_told {
                self.note_ended(&key, names);
            }
        }
        removed
    }

    pub fn remove_expired_fields(&mut self, now: i64) -> Vec<Value> {
        let mut removed = Vec::new();
        while removed.len() < REMOVED_TOGETHER
            && let Some((expiry, position)) = self.field_expiries.first()
            && *expiry <= now
        {
            let position = *position as usize;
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
        let due = self.field_expiries.range(..(now + 1, 0));
        let due = due.map(|(_, position)| *position as usize);
        let ended = due.filter(|position| !self.rows.items[*position].is_present());
        let mut ended = ended.collect::<Vec<_>>();
        ended.sort_unstable();
        let ended = ended.into_iter().rev();
        ended.map(|position| self.remove_at(position)).collect()
    }
}

fn change(
    key: &[u8],
    fields: &[Key],
    now: i64,
    held: &mut Locks,
    change: impl Fn(&mut Hash, usize) -> i64,
) -> Option<Outcome<Vec<i64>>> {
    let changed = change_group_at(key, None, Some(now), held, |group, _| {
        let Group::Hash(hash) = group else {
            return Err(WRONG_TYPE);
        };
        let results = fields
            .iter()
            .map(|field| match hash.find_unexpired(field, now) {
                Some(position) => change(hash, position),
                None => MISSING,
            });
        let results = results.collect::<Vec<_>>();
        let changes = results.iter().filter(|result| **result > REFUSED).count();
        Ok((results, changes))
    })?;
    Some(changed.map(|results| results.unwrap_or_else(|| vec![MISSING; fields.len()])))
}

fn reply(results: Outcome<Vec<i64>>, replies: &mut Vec<u8>) -> Option<()> {
    match results {
        Ok(results) => {
            write_integer(b'*', results.len() as i64, replies);
            for result in results {
                write_integer(b':', result, replies);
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
    let now = field_time();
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
    let results = change(key, fields, now, held, |hash, position| {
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
        Ok(fields) => change(key, fields, field_time(), held, |hash, position| {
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
    let now = now();
    let start = if name.ends_with(b"TTL") { now } else { 0 };
    let in_milliseconds = name.starts_with(b"HP");
    lists::read_fields(key, held, replies, |hash, replies| {
        let positions = fields.iter().map(|field| hash.find_unexpired(field, now));
        let times = positions.map(|position| match position.map(|place| hash.expiry(place)) {
            None => MISSING,
            Some(NEVER) => WITHOUT_EXPIRY,
            Some(expiry) if in_milliseconds => (expiry - start).max(0),
            Some(expiry) => ((expiry - start).max(0) / 500 + 1) / 2,
        });
        write_integer(b'*', fields.len() as i64, replies);
        times.for_each(|time| write_integer(b':', time, replies));
        Some(())
    })
}
