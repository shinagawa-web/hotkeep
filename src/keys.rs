use std::collections::BTreeSet;
use std::hint::{black_box, spin_loop};
use std::io::Write;
use std::iter::successors;
use std::ops::Range;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use std::{mem, thread};

use crate::clients::Client;
use crate::counts::{self, FREED_LARGE};
use crate::due_blocks::DueBlocks;
use crate::ends::Due;
use crate::slot_moves;
use crate::watch::count_changes;
use crate::{
    DATA, DATABASES, DUE, Item, Key, LOCK_PAUSE, LOCK_STARTS, Locked, Locks, MEMORY_LIMIT, NEVER,
    NO_DATABASE, NOT_A_NUMBER, NOT_AWAITED, Outcome, Row, Rows, SHARDS, SPINS, STORED,
    SYNTAX_ERROR, Shard, Table, bulk, change_stored, cluster, find_shard, find_table, has_due,
    hash_key, let_others_run, lock_shard, lock_table, missing, now, parse_number, random, room,
    run_noted, scan, select, shard_count, shorten, wait_for,
};
use crate::{commands, copies, measures, operating, replicas, scripts, tracking};

pub const NO_KEY: &str = "-ERR no such key\r\n";
const NO_SWAP: &str = "-ERR SWAPDB is not allowed in cluster mode\r\n";
const SAME_KEY: &str = "-ERR source and destination objects are the same\r\n";
const BAD_TIME: &str = "-ERR invalid expire time in 'expireat' command\r\n";
const NOT_WITH_NX: &str =
    "-ERR NX and XX, GT or LT options at the same time are not compatible\r\n";
const GT_AND_LT: &str = "-ERR GT and LT options at the same time are not compatible\r\n";
const MOST_TRIES: usize = 64;
const READ_TOGETHER: usize = 16;
const MOST_USED_PART: usize = 4;
const EXPIRY_OPTIONS: [&[u8]; 4] = [b"NX", b"XX", b"GT", b"LT"];

#[derive(Default)]
struct Found {
    count: usize,
    bulks: Vec<u8>,
}

type Contents = (Rows<Item>, DueBlocks, BTreeSet<Due>);

impl Table {
    fn empty(&mut self) -> Contents {
        slot_moves::note_emptied(self.number);
        self.mark_all_changed();
        let room = self.rows.items.capacity();
        let contents = (
            mem::take(&mut self.rows),
            mem::take(&mut self.expiries),
            mem::take(&mut self.field_expiries),
        );
        self.note_exchanged(room);
        contents
    }

    fn exchange(&mut self, other: &mut Table) {
        self.mark_all_changed();
        other.mark_all_changed();
        let rooms = [&*self, other].map(|table| table.rows.items.capacity());
        mem::swap(&mut self.rows, &mut other.rows);
        mem::swap(&mut self.expiries, &mut other.expiries);
        mem::swap(&mut self.field_expiries, &mut other.field_expiries);
        self.note_exchanged(rooms[0]);
        other.note_exchanged(rooms[1]);
    }

    fn forget_counts(&self, (rows, expiries, field_expiries): &Contents) {
        let database = self.number / SHARDS;
        counts::add_to(database, counts::KEYS, -(rows.items.len() as i64));
        let with_ending_fields = field_expiries.len() as i64;
        counts::add_to(database, counts::WITH_ENDING_FIELDS, -with_ending_fields);
        if !expiries.is_empty() {
            for item in &rows.items {
                counts::change_end(database, item.end.time(), NEVER);
            }
        }
    }

    fn note_exchanged(&mut self, room: usize) {
        self.note_move();
        self.note_room(room);
        self.note_filled();
        self.note_ending();
        self.note_due(self.first_due());
        self.mark_all_changed();
        let marks = self.watched.values_mut().flatten();
        marks.for_each(|(_, start)| *start = now());
    }

    pub fn is_unused(&self) -> bool {
        self.rows.items.capacity() == 0
    }

    fn is_unknown(&self) -> bool {
        self.is_unused() && self.watched.is_empty() && self.waiting.is_empty()
    }

    fn has_ends(&self) -> bool {
        !self.expiries.is_empty() || !self.field_expiries.is_empty()
    }

    fn has_due(&self, now: i64) -> bool {
        let first = self.field_expiries.first();
        self.first_held(now).is_some() || first.is_some_and(|due| due.expiry() <= now)
    }

    fn remove_due(&mut self, now: i64) -> Vec<Item> {
        if !self.has_due(now) {
            return Vec::new();
        }
        let mut removed: Vec<_> = self.remove_ended_hashes(now).into_iter().collect();
        loop {
            let expired = self.remove_expired(now);
            if expired.is_empty() {
                return removed;
            }
            removed.extend(expired);
        }
    }

    fn remove_last(&mut self, count: usize) -> Vec<Item> {
        let items = self.rows.items.iter().enumerate().rev();
        let kept = items.filter(|(_, item)| !self.leaving.contains(item.key()));
        let places: Vec<_> = kept.take(count).map(|(place, _)| place).collect();
        let removed = places.into_iter().map(|place| self.remove_at(place));
        removed.collect()
    }

    fn remove_each(&mut self) -> Vec<Item> {
        let awaited: Vec<_> = self.waiting.keys().cloned().collect();
        for key in awaited {
            let position = self.find(hash_key(&key), &key).into_iter();
            position.for_each(|position| self.note_removed_stream(position, &key));
        }
        self.remove_last(usize::MAX)
    }

    fn mark_all_changed(&mut self) {
        if self.watched.is_empty() && self.waiting.is_empty() {
            return;
        }
        let keys = self.watched.keys().chain(self.waiting.keys());
        let changed = keys.filter(|key| {
            let position = self.find(hash_key(key), key);
            position.is_some_and(|position| self.rows.items[position].is_unexpired())
        });
        for key in changed.cloned().collect::<Vec<_>>() {
            self.mark_changes(&key, 0);
            let item = self.find(hash_key(&key), &key);
            let kind = item.map(|position| self.rows.items[position].value().kind());
            self.note_ready(&key, kind.unwrap_or_default());
        }
    }
}

impl Found {
    fn add<'a>(
        &mut self,
        items: impl IntoIterator<Item = &'a Item>,
        pattern: &[u8],
        now: i64,
    ) -> Option<()> {
        let takes_all = pattern == b"*";
        for item in items {
            let is_wanted = takes_all || scan::matches(pattern, item.key());
            if is_wanted && item.is_unexpired_at(now) {
                self.count += 1;
                bulk(item.key(), &mut self.bulks)?;
            }
        }
        Some(())
    }
}

impl<T: Row + Clone> Clone for Rows<T> {
    fn clone(&self) -> Self {
        let mut rows = Rows {
            items: self.items.clone(),
            index: Vec::new(),
        };
        rows.build_index();
        rows
    }
}

pub fn lock(shards: impl Iterator<Item = usize>, held: &mut Locks) -> Option<()> {
    let first = held.database * SHARDS;
    let mut numbers: Vec<_> = shards.map(|shard| first + shard).collect();
    if numbers.len() < shard_count() / 16 {
        numbers.sort_unstable();
        numbers.dedup();
    } else {
        numbers = sort_many(&numbers, first);
    }
    held.tables.reserve(numbers.len());
    if held.is_free() {
        numbers.iter().for_each(|number| touch_table(*number));
        lock_whole(&numbers, held)?;
    }
    lock_sorted(numbers.into_iter(), held)
}

fn touch_table(number: usize) {
    black_box(find_table(number).map(|shard| shard.0.is_poisoned()));
}

fn lock_whole(numbers: &[usize], held: &mut Locks) -> Option<()> {
    let mut awaited = numbers.first();
    let mut starts = 0;
    while awaited.is_some() && starts < LOCK_STARTS {
        held.tables.clear();
        lock_sorted(awaited.copied().into_iter(), held)?;
        awaited = numbers.iter().find(|number| !lock_soon(**number, held));
        starts += 1;
    }
    held.tables.keep_if(awaited.is_none());
    Some(())
}

fn lock_soon(number: usize, held: &mut Locks) -> bool {
    let (Err(place), Some(shard)) = (held.tables.find(number), find_table(number)) else {
        return true;
    };
    let table = (0..SPINS).find_map(|_| try_once(shard));
    let taken = table.map(|table| held.tables.insert(place, number, table));
    taken.is_some()
}

fn try_once(shard: &'static Shard) -> Option<Locked> {
    let table = shard.try_lock();
    table.is_none().then(spin_loop);
    table
}

fn sort_many(numbers: &[usize], first: usize) -> Vec<usize> {
    let mut wanted = vec![false; shard_count()];
    for number in numbers {
        wanted[number - first] = true;
    }
    let shards = (0..wanted.len()).filter(|shard| wanted[*shard]);
    shards.map(|shard| first + shard).collect()
}

pub fn lock_tables(numbers: BTreeSet<usize>, held: &mut Locks) -> Option<()> {
    lock_sorted(numbers.into_iter(), held)
}

pub fn lock_sorted(numbers: impl Iterator<Item = usize>, held: &mut Locks) -> Option<()> {
    for number in numbers {
        if let Err(place) = held.tables.find(number)
            && let Some(table) = find_table(number)
        {
            if !held.in_script {
                lock_in_order(number, held)?;
                continue;
            }
            let table = lock_or_miss(table, number, held);
            held.missed |= table.is_none();
            held.tables.insert(place, number, table?);
        }
    }
    Some(())
}

fn lock_or_miss(table: &'static Shard, number: usize, held: &Locks) -> Option<Locked> {
    match held.turn {
        Some(_) => lock_first(table, number),
        None => table.try_lock(),
    }
}

fn lock_first(table: &'static Shard, number: usize) -> Option<Locked> {
    table.try_lock().or_else(|| {
        scripts::AWAITED.store(number, Relaxed);
        let table = table.lock();
        scripts::AWAITED.store(NOT_AWAITED, Relaxed);
        table
    })
}

fn lock_in_order(mut number: usize, held: &mut Locks) -> Option<()> {
    let mut wanted = Vec::new();
    loop {
        let table = wait_for(&find_table(number)?.0, !held.tables.is_empty())?;
        if let (Some(table), Err(place)) = (table, held.tables.find(number)) {
            held.tables.insert(place, number, Locked::new(table));
        } else {
            wanted.push(number);
            wanted.extend(held.tables.numbers());
            wanted.sort_unstable_by(|number, other| other.cmp(number));
            held.tables.clear();
            thread::sleep(LOCK_PAUSE);
        }
        let Some(next) = wanted.pop() else {
            return Some(());
        };
        number = next;
    }
}

pub fn find_databases(name: &[u8], request: &[Key], database: usize) -> Vec<usize> {
    let other = match name {
        b"FLUSHALL" => return copies::databases_beside(database).collect(),
        b"SWAPDB" => return find_swapped(request, database),
        b"SELECT" => select(&request[1]).ok(),
        b"MOVE" => select(&request[2]).ok(),
        b"COPY" => read_copy(&request[3..], database).ok().map(|read| read.1),
        _ => return vec![database],
    };
    [database].into_iter().chain(other).collect()
}

fn find_swapped(request: &[Key], database: usize) -> Vec<usize> {
    let swapped = read_swap(&request[1], &request[2]);
    swapped.map_or(Vec::new(), |databases| {
        copies::put_beside(database, databases).into()
    })
}

pub fn find_unknown(options: &[Key]) -> Option<&Key> {
    let is_known = |option: &Key| {
        let mut names = EXPIRY_OPTIONS.iter();
        names.any(|name| option.eq_ignore_ascii_case(name))
    };
    options.iter().find(|option| !is_known(option))
}

pub fn refuse_option(option: &[u8], replies: &mut Vec<u8>) -> Option<()> {
    let text = option.split(|byte| *byte == 0).next()?;
    let last = text.iter().rposition(|byte| !b"\r\n".contains(byte));
    replies.extend(b"-ERR Unsupported option ");
    replies.extend(shorten(text, last.map_or(0, |last| last + 1)));
    replies.extend(b"\r\n");
    Some(())
}

pub fn find_conflict(options: &[Key]) -> Option<&'static str> {
    match read_conditions(options) {
        [true, xx, gt, lt] if xx || gt || lt => Some(NOT_WITH_NX),
        [_, _, true, true] => Some(GT_AND_LT),
        _ => None,
    }
}

pub fn read_conditions(options: &[Key]) -> [bool; 4] {
    EXPIRY_OPTIONS.map(|name| {
        let mut options = options.iter();
        options.any(|option| option.eq_ignore_ascii_case(name))
    })
}

pub fn allows([nx, xx, gt, lt]: [bool; 4], before: i64, expiry: i64) -> bool {
    if before == NEVER {
        !xx && !gt
    } else {
        !nx && !(gt && expiry <= before) && !(lt && expiry >= before)
    }
}

pub fn expire_since(
    key: &[u8],
    expiry: i64,
    now: i64,
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let expiry = expiry.max(0);
    let conditions = read_conditions(options);
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let allowed = options.is_empty()
        || shard
            .get(hash, key)
            .is_some_and(|item| allows(conditions, item.expiry(), expiry));
    let expired = allowed.then(|| shard.expire_unless_past(hash, key, expiry, now));
    let (changed, removed) = expired.unwrap_or_default();
    drop(shard);
    drop(removed);
    write!(replies, ":{}\r\n", i32::from(changed)).ok()
}

fn expire(
    key: &[u8],
    expiry: i64,
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    expire_since(key, expiry, now(), options, held, replies)
}

pub fn expire_at(
    name: &[u8],
    key: &[u8],
    time: &[u8],
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let unit = if name == b"EXPIREAT" { 1000 } else { 1 };
    let time = parse_number(time, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER);
    match time.and_then(|time| time.checked_mul(unit).ok_or(BAD_TIME)) {
        Ok(expiry) => expire(key, expiry, options, held, replies)?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn expiry_time(name: &[u8], key: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let shard = lock_shard(hash_key(key), held)?;
    let time = match counts::found(shard.look_at(key)).map(Item::expiry) {
        Some(NEVER) => -1,
        Some(expiry) if name == b"PEXPIRETIME" => expiry,
        Some(expiry) => (expiry / 500 + 1) / 2,
        None => -2,
    };
    write!(replies, ":{time}\r\n").ok()
}

pub fn rename(
    from: &[u8],
    to: &mut Key,
    only_new: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match put(from, to, held.database, true, !only_new, held)? {
        Ok(is_put) if only_new => write!(replies, ":{}\r\n", i32::from(is_put)).ok()?,
        Ok(_) => replies.extend(b"+OK\r\n"),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn copy(
    from: &[u8],
    to: &mut Key,
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let read = match read_copy(options, held.database) {
        Ok((_, database)) if *from == **to && database == held.database => Err(SAME_KEY),
        read => read,
    };
    match read {
        Ok((replaces, database)) => {
            let is_put = put(from, to, database, false, replaces, held)?;
            write!(replies, ":{}\r\n", i32::from(is_put == Ok(true))).ok()?;
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn change_database(
    key: &mut Key,
    number: &[u8],
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let is_known = |option: &Key| option.eq_ignore_ascii_case(b"REPLACE");
    let read = if options.len() > 1 || !options.iter().all(is_known) {
        Err(SYNTAX_ERROR)
    } else {
        select(number)
    };
    match read {
        Ok(database) if database == held.database => replies.extend(SAME_KEY.as_bytes()),
        Ok(database) => {
            let from = key.clone();
            let is_put = put(&from, key, database, true, !options.is_empty(), held)?;
            write!(replies, ":{}\r\n", i32::from(is_put == Ok(true))).ok()?;
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn read_swap(first: &[u8], second: &[u8]) -> Outcome<[usize; 2]> {
    if cluster::is_on() {
        return Err(NO_SWAP);
    }
    let read = |number: &[u8], error| match select(number) {
        Err(NO_DATABASE) => Ok(None),
        read => read.map(Some).map_err(|_| error),
    };
    let first = read(first, "-ERR invalid first DB index\r\n")?;
    let second = read(second, "-ERR invalid second DB index\r\n")?;
    let both = first.zip(second).ok_or(NO_DATABASE)?;
    Ok(both.into())
}

pub fn swap(first: &[u8], second: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let [first, second] = match read_swap(first, second) {
        Ok(databases) => copies::put_beside(held.database, databases),
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let sorted = [first.min(second), first.max(second)];
    let holds_used = lock_both_used(sorted, held)?;
    if !holds_used {
        lock_both(sorted, held)?;
    }
    let words = [first, second].map(|database| database.to_string());
    held.note(&[b"SWAPDB", words[0].as_bytes(), words[1].as_bytes()]);
    if holds_used {
        exchange_held(sorted, held)?;
    } else {
        exchange(first, second, held)?;
    }
    if first != second {
        tracking::note_all_changed();
    }
    held.let_go();
    replies.extend(b"+OK\r\n");
    Some(())
}

fn lock_both([first, second]: [usize; 2], held: &mut Locks) -> Option<()> {
    let shards = 0..if first == second { 0 } else { shard_count() };
    let sorted = [first, second].into_iter().flat_map(|database| {
        let start = database * SHARDS;
        shards.clone().map(move |shard| start + shard)
    });
    lock_sorted(sorted, held)
}

fn lock_both_used(databases: [usize; 2], held: &mut Locks) -> Option<bool> {
    let is_alone = held.is_free() && !scripts::is_busy() && databases[0] != databases[1];
    let has_few = room::count_used(&databases) < shard_count() / MOST_USED_PART;
    if !is_alone || !has_few || databases.into_iter().any(counts::has_ends) {
        return Some(false);
    }
    lock_until_held(|_| list_both_used(databases), held)?;
    let holds_all = !replicas::are_there() && !held.tables.values().any(Table::has_ends);
    held.tables.keep_if(holds_all);
    Some(holds_all)
}

fn list_both_used(databases: [usize; 2]) -> Vec<usize> {
    let used = room::list_used(&databases);
    let numbers = databases.iter().flat_map(|database| {
        let first = database * SHARDS;
        used.iter().map(move |shard| first + shard)
    });
    numbers.collect()
}

fn exchange_held([first, second]: [usize; 2], held: &mut Locks) -> Option<()> {
    let numbers = held.tables.numbers();
    let numbers: Vec<_> = numbers
        .take_while(|number| number / SHARDS == first)
        .collect();
    let mut moved = 0;
    for number in numbers {
        let shard = number % SHARDS;
        let [one, other] = held.tables.pair(number, second * SHARDS + shard)?;
        moved += other.rows.items.len() as i64 - one.rows.items.len() as i64;
        one.exchange(other);
    }
    counts::add_to(first, counts::KEYS, moved);
    counts::add_to(second, counts::KEYS, -moved);
    count_changes(0, 1);
    Some(())
}

pub fn exchange(first: usize, second: usize, held: &mut Locks) -> Option<()> {
    counts::swap_databases(first, second);
    count_changes(0, 1);
    for shard in 0..if first == second { 0 } else { shard_count() } {
        let numbers = [first, second].map(|database| database * SHARDS + shard);
        let [first, second] = held.tables.pair(numbers[0], numbers[1])?;
        if !first.is_unknown() || !second.is_unknown() {
            first.exchange(second);
        }
    }
    Some(())
}

fn read_copy(options: &[Key], mut database: usize) -> Outcome<(bool, usize)> {
    let mut replaces = false;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        if option.eq_ignore_ascii_case(b"REPLACE") {
            replaces = true;
        } else if option.eq_ignore_ascii_case(b"DB") {
            database = select(rest.next().ok_or(SYNTAX_ERROR)?)?;
        } else {
            return Err(SYNTAX_ERROR);
        }
    }
    Ok((replaces, database))
}

fn put(
    from: &[u8],
    to: &mut Key,
    database: usize,
    moves: bool,
    replaces: bool,
    held: &mut Locks,
) -> Option<Outcome<bool>> {
    let (old, new) = (hash_key(from), hash_key(to));
    let source = held.database * SHARDS + find_shard(old);
    let target = database * SHARDS + find_shard(new);
    lock_tables([source, target].into(), held)?;
    let table = lock_table(target, held)?;
    let is_taken = table.find(new, to).is_some() && table.find_expired(new, to).is_none();
    drop(table);
    let mut shard = lock_table(source, held)?;
    let item = shard.get(old, from);
    if !moves {
        counts::found(item);
    }
    let Some(item) = item else {
        return Some(Err(NO_KEY));
    };
    if source == target && *from == **to {
        return Some(Ok(false));
    }
    if is_taken && !replaces {
        if held.idle.is_none() {
            lock_table(target, held)?.get(new, to);
        }
        return Some(Ok(false));
    }
    let expiry = item.expiry();
    let value = if moves {
        shard.remove_moved(old, from)?.into_value()
    } else {
        item.value().to_value()
    };
    if database == held.database {
        held.forget_idle(to);
    }
    let mut table = lock_table(target, held)?;
    let replaced = table.remove(new, to);
    table.count_changes(-i64::from(moves) - i64::from(replaced.is_some()));
    table.insert(new, mem::take(to), value, expiry);
    drop(table);
    held.let_go();
    drop(replaced);
    Some(Ok(true))
}

pub fn next_shard(from: usize, held: &Locks) -> usize {
    if held.in_script {
        from
    } else {
        room::next_used(held.database, from)
    }
}

pub fn list_numbers(database: usize, takes_all: bool) -> Vec<usize> {
    let first = database * SHARDS;
    if takes_all {
        let numbers = first..first + shard_count();
        let opened = numbers.filter(|number| find_table(*number).is_some());
        return opened.collect();
    }
    let used = room::list_used(&[database]).into_iter();
    used.map(|shard| first + shard).collect()
}

pub fn lock_until_held(list: impl Fn(&Locks) -> Vec<usize>, held: &mut Locks) -> Option<()> {
    let mut wanted = list(held);
    while !held.tables.has_all(&wanted) {
        held.tables.clear();
        held.tables.reserve(wanted.len());
        lock_sorted(wanted.into_iter(), held)?;
        wanted = list(held);
    }
    Some(())
}

fn list_used(held: &Locks) -> Vec<usize> {
    let first = next_shard(0, held);
    let shards = successors(Some(first), |shard| Some(next_shard(shard + 1, held)));
    shards.take_while(|shard| *shard < shard_count()).collect()
}

fn lock_used(held: &mut Locks) -> Option<Vec<usize>> {
    let (first, is_free) = (held.database * SHARDS, held.is_free());
    let mut used = list_used(held);
    while is_free && !used.iter().all(|shard| held.tables.has(first + shard)) {
        held.tables.clear();
        lock(used.into_iter(), held)?;
        used = list_used(held);
    }
    Some(used)
}

pub fn find(pattern: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let now = replicas::field_time();
    let mut found = Found::default();
    if scan::is_plain(pattern) {
        let hash = hash_key(pattern);
        let table = lock_shard(hash, held)?;
        let place = table.find(hash, pattern);
        let items = place.map(|place| &table.rows.items[place]);
        found.add(items, pattern, now)?;
    } else if !held.is_free() || !find_at_once(pattern, now, held, &mut found)? {
        found = Found::default();
        for shard in lock_used(held)? {
            let table = lock_shard((shard as u64) << 32, held)?;
            found.add(&table.rows.items, pattern, now)?;
        }
    }
    held.let_go();
    write!(replies, "*{}\r\n", found.count).ok()?;
    replies.extend(found.bulks);
    Some(())
}

fn find_at_once(pattern: &[u8], now: i64, held: &mut Locks, found: &mut Found) -> Option<bool> {
    let first = held.database * SHARDS;
    let used = list_used(held);
    held.tables.reserve(used.len());
    let mut holds_all = true;
    for shards in used.chunks(READ_TOGETHER) {
        let place = held.tables.len();
        holds_all = holds_all && shards.iter().all(|shard| lock_soon(first + shard, held));
        let tables = held.tables.values().skip(place);
        tables.for_each(|table| table.rows.touch_first());
        let firsts = held.tables.values().skip(place);
        let firsts = firsts.filter_map(|table| table.rows.items.first());
        firsts.for_each(Item::touch_key);
        for table in held.tables.values().skip(place) {
            found.add(&table.rows.items, pattern, now)?;
        }
    }
    let mut used = list_used(held).into_iter();
    let is_whole = holds_all && used.all(|shard| held.tables.has(first + shard));
    held.tables.clear();
    Some(is_whole)
}

fn knows_count(held: &Locks) -> bool {
    held.is_free() && !scripts::is_busy()
}

pub fn count(held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let count = if knows_count(held) {
        remove_all_due(held)?;
        room::keys(held.database) as usize
    } else if let Some(kept) = held.kept_count {
        kept as usize
    } else if held.in_multi && !held.in_script {
        count_held(held)
    } else {
        count_one_by_one(held)?
    };
    write!(replies, ":{count}\r\n").ok()
}

pub fn keep_count(database: usize, held: &mut Locks) -> bool {
    let kept = room::keys(database);
    let is_right = !counts::has_ends(database) && !scripts::is_busy();
    held.kept_count = is_right.then_some(kept);
    is_right
}

fn remove_all_due(held: &mut Locks) -> Option<()> {
    let now = operating::removal_time();
    if !has_due(held.database, now) || !counts::has_ends(held.database) {
        return Some(());
    }
    let due = &DUE[held.database][..shard_count()];
    let mut spent = Duration::ZERO;
    for (shard, due) in due.iter().enumerate() {
        if due.load(Relaxed) <= now {
            let mut table = lock_shard((shard as u64) << 32, held)?;
            let start = Instant::now();
            let mut removed = table.remove_due(now);
            drop(table);
            if !operating::FREES_LATER.load(Relaxed) {
                removed.clear();
            }
            spent += start.elapsed();
        }
    }
    measures::note_spike("expire-cycle", spent);
    Some(())
}

fn count_held(held: &mut Locks) -> usize {
    let now = operating::removal_time();
    let database = held.database;
    let tables = held.tables.values_mut();
    let tables = tables.filter(|table| table.number / SHARDS == database);
    let counts = tables.map(|table| {
        drop(table.remove_due(now));
        table.rows.items.len()
    });
    counts.sum()
}

fn count_one_by_one(held: &mut Locks) -> Option<usize> {
    let mut count = 0;
    let now = operating::removal_time();
    let mut shard = next_shard(0, held);
    while shard < shard_count() {
        count += read_present_at(shard, now, held, |table| table.rows.items.len())?;
        shard = next_shard(shard + 1, held);
    }
    Some(count)
}

pub fn choose(protocol: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let mut now = operating::removal_time();
    if replicas::are_all_of_valkey() && !replicas::leaves_ended() {
        now = crate::now();
    }
    for _ in 0..MOST_TRIES {
        let Some(shard) = room::choose(held.database) else {
            break;
        };
        if let Some(key) = try_shard(shard, now, held)? {
            return bulk(&key, replies);
        }
    }
    let mut chosen = choose_from_all(now, Item::is_unexpired, held)?;
    if chosen.is_none() && replicas::leaves_ended() {
        chosen = choose_from_all(now, |_| true, held)?;
    }
    match chosen {
        Some(key) => bulk(&key, replies)?,
        None => missing(protocol, replies),
    }
    Some(())
}

fn try_shard(shard: usize, now: i64, held: &mut Locks) -> Option<Option<Key>> {
    let database = held.database;
    read_present_at(shard, now, held, |table| {
        let position = random() % room::most(database);
        let item = table.rows.items.get(position);
        let item = item.filter(|item| item.is_unexpired());
        item.map(|item| item.key().into())
    })
}

fn choose_from_all(
    now: i64,
    is_wanted: impl Fn(&Item) -> bool,
    held: &mut Locks,
) -> Option<Option<Key>> {
    let (database, visits_all) = (held.database, held.in_script);
    if knows_count(held) && room::keys(database) == 0 {
        return Some(None);
    }
    let mut count = 0;
    let mut chosen = None;
    for shard in 0..shard_count() {
        if !visits_all && !room::is_opened(database, shard) {
            continue;
        }
        read_present_at(shard, now, held, |table| {
            let items = table.rows.items.iter().filter(|item| is_wanted(item));
            let items: Vec<_> = items.collect();
            count += items.len();
            if !items.is_empty() && random() % count < items.len() {
                chosen = Some(items[random() % items.len()].key().into());
            }
        })?;
    }
    Some(chosen)
}

pub fn read_present<T>(
    shard: usize,
    held: &mut Locks,
    read: impl FnOnce(&Table) -> T,
) -> Option<T> {
    read_present_at(shard, operating::removal_time(), held, read)
}

fn read_present_at<T>(
    shard: usize,
    now: i64,
    held: &mut Locks,
    read: impl FnOnce(&Table) -> T,
) -> Option<T> {
    let mut removed = Vec::new();
    let mut table = lock_shard((shard as u64) << 32, held)?;
    removed.extend(table.remove_due(now));
    Some(read(&table))
}

pub fn remove_from(slot: usize, count: usize, held: &mut Locks) -> Option<Vec<Item>> {
    let mut table = lock_shard((slot as u64) << 32, held)?;
    Some(table.remove_last(count))
}

pub fn remove_slot(slot: usize, held: &mut Locks) -> Option<()> {
    let removed = lock_shard((slot as u64) << 32, held)?.remove_each();
    held.let_go();
    let_others_run(|| drop(removed));
    Some(())
}

pub fn remove_all(
    name: &[u8],
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if options.len() > 1 || !options.iter().all(is_mode) {
        replies.extend(SYNTAX_ERROR.as_bytes());
        return Some(());
    }
    let databases = if name == b"FLUSHALL" {
        copies::databases_beside(held.database)
    } else {
        held.database..held.database + 1
    };
    measures::forget_hot_keys(&databases);
    let numbers = databases.start * SHARDS..databases.end * SHARDS;
    if !lock_all_used(databases.clone(), held)? {
        lock_opened(databases, held)?;
        let words = [name].into_iter().chain(options.iter().map(|word| &**word));
        held.note(&words.collect::<Vec<_>>());
    }
    let is_at_once = options
        .first()
        .map_or(!cluster::FLUSHES_LATER.is_on(), |option| {
            option.eq_ignore_ascii_case(b"SYNC")
        });
    let removed = empty_tables(numbers, held);
    let freed: usize = removed.iter().map(|contents| contents.0.items.len()).sum();
    counts::add(FREED_LARGE, u64::from(!is_at_once) * freed as u64);
    tracking::note_all_changed();
    held.let_go();
    let_others_run(|| drop(removed));
    replies.extend(b"+OK\r\n");
    Some(())
}

pub fn is_mode(option: &Key) -> bool {
    option.eq_ignore_ascii_case(b"ASYNC") || option.eq_ignore_ascii_case(b"SYNC")
}

pub fn empty_all(held: &mut Locks) {
    held.note(&[b"FLUSHALL"]);
    drop(empty_tables(0..DATABASES * SHARDS, held));
    tracking::note_all_changed();
}

fn empty_tables(numbers: Range<usize>, held: &mut Locks) -> Vec<Contents> {
    let mut removed = Vec::new();
    let tables = held.tables.values_mut();
    let tables = tables.filter(|table| numbers.contains(&table.number));
    for table in tables.filter(|table| !table.is_unknown()) {
        if MEMORY_LIMIT.load(Relaxed) > 0 {
            let items = table.rows.items.iter();
            change_stored(items.map(|item| item.memory()).sum(), 0);
        }
        let contents = table.empty();
        table.forget_counts(&contents);
        table.count_changes(contents.0.items.len() as i64);
        removed.push(contents);
    }
    removed
}

fn lock_all_used(databases: Range<usize>, held: &mut Locks) -> Option<bool> {
    if !held.is_free() || scripts::is_busy() {
        return Some(false);
    }
    lock_until_held(|_| list_all_used(databases.clone()), held)?;
    let holds_all = !replicas::are_there();
    held.tables.keep_if(holds_all);
    Some(holds_all)
}

fn list_all_used(databases: Range<usize>) -> Vec<usize> {
    let used = find_opened(databases).flat_map(|database| list_numbers(database, false));
    used.collect()
}

pub fn lock_everything(count: usize, held: &mut Locks) -> Option<()> {
    lock_opened(0..count, held)
}

fn find_opened(databases: Range<usize>) -> impl Iterator<Item = usize> {
    databases.filter(|database| DATA[*database].get().is_some())
}

fn lock_opened(databases: Range<usize>, held: &mut Locks) -> Option<()> {
    let mut locked = 0;
    while locked < find_opened(databases.clone()).count() {
        locked = find_opened(databases.clone()).count();
        let numbers = find_opened(databases.clone()).flat_map(|database| {
            let first = database * SHARDS;
            first..first + shard_count()
        });
        lock_sorted(numbers, held)?;
    }
    Some(())
}

fn keeps_stored(limit: usize) -> bool {
    let change = |known| (known > 0 || limit == 0).then_some(limit);
    MEMORY_LIMIT.try_update(Relaxed, Relaxed, change).is_ok()
}

pub fn change_memory_limit(limit: usize, held: &mut Locks) -> Option<()> {
    if keeps_stored(limit) {
        return Some(());
    }
    lock_everything(DATABASES, held)?;
    let items = held.tables.values().flat_map(|table| &table.rows.items);
    STORED.0.store(items.map(Item::memory).sum(), Relaxed);
    MEMORY_LIMIT.store(limit, Relaxed);
    held.tables.values().for_each(|table| {
        table.note_filled();
        table.note_ending();
    });
    Some(())
}

impl Locks {
    pub fn forget_idle(&mut self, key: &[u8]) {
        if let Some(idle) = &mut self.idle {
            idle.retain(|(known, _)| **known != *key);
        }
    }
}

pub fn run_unnoticed(
    name: &[u8],
    request: &mut [Key],
    client: &mut Client,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let keys = commands::find_valid_keys(name, request);
    let keys: Vec<_> = keys.into_iter().flatten().cloned().collect();
    let mut idle = Vec::new();
    for key in keys {
        let shard = lock_shard(hash_key(&key), held)?;
        let used = shard.look_at(&key).map(|item| item.used.load(Relaxed));
        drop(shard);
        idle.extend(used.map(|used| (key, used)));
    }
    held.idle = Some(idle);
    let done = run_noted(name, request, client, held, replies);
    for (key, used) in held.idle.take().into_iter().flatten() {
        if let Some(item) = lock_shard(hash_key(&key), held)?.look_at(&key) {
            item.used.store(used, Relaxed);
        }
    }
    done
}
