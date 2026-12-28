use std::collections::BTreeSet;
use std::collections::btree_map::Entry;
use std::io::Write;
use std::mem;

use crate::{
    DATA, Key, Locks, MEMORY_LIMIT, NEVER, NOT_A_NUMBER, Outcome, Row, Rows, SHARDS, SYNTAX_ERROR,
    Table, bulk, change_stored, find_shard, hash_key, lock_shard, missing, now, parse_number,
    random, scan, select, shorten,
};

pub const NO_KEY: &str = "-ERR no such key\r\n";
const SAME_KEY: &str = "-ERR source and destination objects are the same\r\n";
const BAD_TIME: &str = "-ERR invalid expire time in 'expireat' command\r\n";
const NOT_WITH_NX: &str =
    "-ERR NX and XX, GT or LT options at the same time are not compatible\r\n";
const GT_AND_LT: &str = "-ERR GT and LT options at the same time are not compatible\r\n";
const EXPIRY_OPTIONS: [&[u8]; 4] = [b"NX", b"XX", b"GT", b"LT"];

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
    for shard in shards.collect::<BTreeSet<_>>() {
        if let Entry::Vacant(place) = held.entry(shard) {
            place.insert(DATA[shard].0.lock().ok()?);
        }
    }
    Some(())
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

pub fn expire(
    key: &[u8],
    expiry: i64,
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let conditions = read_conditions(options);
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let allowed = options.is_empty()
        || shard
            .get(hash, key)
            .is_some_and(|item| allows(conditions, item.expiry, expiry));
    let changed = allowed && shard.expire(hash, key, expiry);
    drop(shard);
    write!(replies, ":{}\r\n", i32::from(changed)).ok()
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
        Ok(expiry) => expire(key, expiry.max(0), options, held, replies)?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn expiry_time(name: &[u8], key: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    let time = match shard.get(hash, key).map(|item| item.expiry) {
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
    match put(from, to, true, !only_new, held)? {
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
    let replaces = match read_copy(options) {
        Ok(_) if *from == **to => Err(SAME_KEY),
        read => read,
    };
    match replaces {
        Ok(replaces) => {
            let is_put = put(from, to, false, replaces, held)?;
            write!(replies, ":{}\r\n", i32::from(is_put == Ok(true))).ok()?;
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn read_copy(options: &[Key]) -> Outcome<bool> {
    let mut replaces = false;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        if option.eq_ignore_ascii_case(b"REPLACE") {
            replaces = true;
        } else if option.eq_ignore_ascii_case(b"DB") {
            let reply = select(rest.next().ok_or(SYNTAX_ERROR)?);
            if reply != "+OK\r\n" {
                return Err(reply);
            }
        } else {
            return Err(SYNTAX_ERROR);
        }
    }
    Ok(replaces)
}

fn put(
    from: &[u8],
    to: &mut Key,
    moves: bool,
    replaces: bool,
    held: &mut Locks,
) -> Option<Outcome<bool>> {
    let is_alone = held.is_empty();
    let (old, new) = (hash_key(from), hash_key(to));
    lock([old, new].into_iter().map(find_shard), held)?;
    let is_taken = lock_shard(new, held)?.get(new, to).is_some();
    let mut shard = lock_shard(old, held)?;
    let Some(item) = shard.get(old, from) else {
        return Some(Err(NO_KEY));
    };
    if *from == **to || is_taken && !replaces {
        return Some(Ok(false));
    }
    let expiry = item.expiry;
    let value = if moves {
        shard.remove(old, from)?.value
    } else {
        item.value.clone()
    };
    let replaced = lock_shard(new, held)?.insert(new, mem::take(to), value, expiry);
    if is_alone {
        held.clear();
    }
    drop(replaced);
    Some(Ok(true))
}

pub fn find(pattern: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let mut count = 0;
    let mut bulks = Vec::new();
    for shard in 0..SHARDS {
        let table = lock_shard((shard as u64) << 32, held)?;
        for item in &table.rows.items {
            if scan::matches(pattern, &item.key) && item.is_present() {
                count += 1;
                bulk(&item.key, &mut bulks)?;
            }
        }
    }
    write!(replies, "*{count}\r\n").ok()?;
    replies.extend(bulks);
    Some(())
}

pub fn count(held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let mut count = 0;
    for shard in 0..SHARDS {
        count += read_present(shard, held, |table| table.rows.items.len())?;
    }
    write!(replies, ":{count}\r\n").ok()
}

pub fn choose(protocol: i64, held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let mut count = 0;
    let mut chosen = None;
    for shard in 0..SHARDS {
        read_present(shard, held, |table| {
            let items = &table.rows.items;
            count += items.len();
            if random() % count.max(1) < items.len() {
                chosen = Some(items[random() % items.len()].key.clone());
            }
        })?;
    }
    match chosen {
        Some(key) => bulk(&key, replies)?,
        None => missing(protocol, replies),
    }
    Some(())
}

fn read_present<T>(shard: usize, held: &mut Locks, read: impl FnOnce(&Table) -> T) -> Option<T> {
    let now = now();
    let mut removed = Vec::new();
    let mut table = lock_shard((shard as u64) << 32, held)?;
    removed.extend(table.remove_ended_hashes(now));
    loop {
        let expired = table.remove_expired(now);
        if expired.is_empty() {
            return Some(read(&table));
        }
        removed.extend(expired);
    }
}

pub fn remove_all(options: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    let is_mode = |option: &Key| {
        option.eq_ignore_ascii_case(b"ASYNC") || option.eq_ignore_ascii_case(b"SYNC")
    };
    if options.len() > 1 || !options.iter().all(is_mode) {
        replies.extend(SYNTAX_ERROR.as_bytes());
        return Some(());
    }
    let is_alone = held.is_empty();
    lock(0..SHARDS, held)?;
    let mut removed = Vec::new();
    for table in held.values_mut() {
        let watched = table.watched.keys();
        let changed = watched.filter(|key| table.find(hash_key(key), key).is_some());
        for key in changed.cloned().collect::<Vec<_>>() {
            table.mark_changed(&key);
        }
        if MEMORY_LIMIT.get().is_some() {
            let items = table.rows.items.iter();
            change_stored(items.map(|item| item.memory()).sum(), 0);
        }
        removed.push((
            mem::take(&mut table.rows),
            mem::take(&mut table.expiries),
            mem::take(&mut table.field_expiries),
        ));
    }
    if is_alone {
        held.clear();
    }
    drop(removed);
    replies.extend(b"+OK\r\n");
    Some(())
}
