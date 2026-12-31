use crate::parts::{join, lock, write};
use crate::{
    Group, Key, Locks, NEVER, SHARDS, Value, commands, find_shard, hash_key, now, replicas, sort,
};

const FROM_OTHER_KEYS: [&[u8]; 12] = [
    b"BITOP",
    b"GEORADIUS",
    b"GEORADIUSBYMEMBER",
    b"GEOSEARCHSTORE",
    b"PFMERGE",
    b"SDIFFSTORE",
    b"SINTERSTORE",
    b"SUNIONSTORE",
    b"ZDIFFSTORE",
    b"ZINTERSTORE",
    b"ZRANGESTORE",
    b"ZUNIONSTORE",
];

pub struct Repeated {
    written: Vec<u8>,
    keys: Vec<(usize, Key)>,
    first_end: i64,
}

fn can_repeat(name: &[u8], request: &[Key]) -> bool {
    match name {
        b"RENAME" | b"RENAMENX" => true,
        b"COPY" => request.len() < 5,
        b"SORT" => request.len() > 3 && !sort::reads_other_keys(name, &request[2..]),
        _ => FROM_OTHER_KEYS.contains(&name),
    }
}

fn rewrite(name: &[u8], request: &[Key]) -> Option<Vec<u8>> {
    match name {
        b"RENAME" | b"RENAMENX" => join(b"RENAME", &[&request[1], &request[2]]),
        b"COPY" => join(b"COPY", &[&request[1], &request[2], b"REPLACE"]),
        _ => Some(write(name, request)),
    }
}

fn has_order(value: &Value) -> bool {
    matches!(value.group(), Ok(Group::List(_)))
}

impl Repeated {
    pub fn read(name: &[u8], request: &[Key], held: &mut Locks) -> Option<Repeated> {
        if !replicas::are_there() || !can_repeat(name, request) {
            return None;
        }
        let first = held.database * SHARDS;
        let keys = commands::find_valid_keys(name, request)?;
        let keys = keys.map(|key| (first + find_shard(hash_key(key)), key.clone()));
        let keys: Vec<_> = keys.collect();
        lock(keys.iter().map(|(number, _)| *number), held)?;
        let items = keys.iter().filter_map(|(number, key)| {
            let table = held.tables.get(*number)?;
            Some(&table.rows.items[table.find(hash_key(key), key)?])
        });
        let items: Vec<_> = items.collect();
        let is_same = name != b"SORT" || items.first().is_some_and(|item| has_order(&item.value));
        let first_end = items.iter().map(|item| item.expiry());
        let first_end = first_end.filter(|expiry| *expiry != NEVER).min();
        is_same.then_some(())?;
        held.collect();
        held.is_noted_later = true;
        Some(Repeated {
            written: rewrite(name, request)?,
            keys,
            first_end: first_end.unwrap_or(i64::MAX),
        })
    }

    pub fn note(self, held: &mut Locks) -> Option<()> {
        held.is_noted_later = false;
        (now() < self.first_end && replicas::are_copied()).then_some(())?;
        let mut is_changed = false;
        for (number, key) in &self.keys {
            let place = held.tables.find(*number).ok()?;
            let table = held.tables.at(place);
            held.changes.collect_ended(table);
            is_changed |= table.dirty.remove(key);
        }
        if is_changed {
            held.changes.select(held.database);
            held.changes.add_written(self.written);
        }
        Some(())
    }
}
