use crate::parts::{join, lock, write};
use crate::{
    Group, Item, Key, Locks, NEVER, SHARDS, View, backlog, commands, find_shard, hash_key, keys,
    now, replicas, sort, valkey_words,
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

const MOVING: [&[u8]; 5] = [b"BLMOVE", b"BRPOPLPUSH", b"LMOVE", b"RPOPLPUSH", b"SMOVE"];

pub struct Repeated {
    written: Vec<u8>,
    is_unknown: bool,
    keys: Vec<(usize, Key)>,
    first_end: i64,
}

pub fn moves_as_one(name: &[u8]) -> bool {
    MOVING.contains(&name) && replicas::are_all_of_valkey() && replicas::are_copied()
}

fn can_repeat(name: &[u8], request: &[Key]) -> bool {
    match name {
        b"RENAME" | b"RENAMENX" | b"COPY" | b"MOVE" => true,
        b"SORT" => request.len() > 3 && !sort::reads_other_keys(name, &request[1], &request[2..]),
        _ => FROM_OTHER_KEYS.contains(&name) || moves_as_one(name),
    }
}

fn rewrite(name: &[u8], request: &[Key], database: usize) -> Option<Vec<u8>> {
    match name {
        b"COPY" | b"MOVE" | b"RENAMENX" if replicas::are_all_of_valkey() => {
            Some(write(name, request))
        }
        b"RENAME" | b"RENAMENX" => join(b"RENAME", &[&request[1], &request[2]]),
        b"COPY" => {
            let number = database.to_string();
            let options = [&b"DB"[..], number.as_bytes(), b"REPLACE"];
            join(
                b"COPY",
                &[&[&*request[1], &request[2]], &options[..]].concat(),
            )
        }
        b"BLMOVE" | b"BRPOPLPUSH" => {
            let words = request[1..request.len() - 1].iter();
            let words: Vec<_> = words.map(|word| &**word).collect();
            join(&name[1..], &words)
        }
        b"MOVE" => join(b"MOVE", &[&request[1], &request[2], b"REPLACE"]),
        _ => Some(write(name, request)),
    }
}

fn place_keys(name: &[u8], request: &[Key], database: usize) -> Option<Vec<(usize, Key)>> {
    let mut keys: Vec<_> = commands::find_valid_keys(name, request)?.collect();
    let target = *keys::find_databases(name, request, database).last()?;
    if name == b"MOVE" {
        keys.push(keys[0]);
    }
    let last = keys.len() - 1;
    let place = |(position, key): (usize, &Key)| {
        let database = [database, target][usize::from(position == last)];
        (database * SHARDS + find_shard(hash_key(key)), key.clone())
    };
    Some(keys.into_iter().enumerate().map(place).collect())
}

fn has_order(value: View) -> bool {
    matches!(value.group(), Ok(Group::List(_)))
}

fn find_items<'a>(keys: &[(usize, Key)], held: &'a Locks) -> impl Iterator<Item = &'a Item> {
    keys.iter().filter_map(|(number, key)| {
        let table = held.tables.get(*number)?;
        Some(&table.rows.items[table.find(hash_key(key), key)?])
    })
}

impl Repeated {
    pub fn read(name: &[u8], request: &[Key], held: &mut Locks) -> Option<Repeated> {
        if !replicas::are_there() || !can_repeat(name, request) {
            return None;
        }
        let keys = place_keys(name, request, held.database)?;
        let target = keys.last()?.0 / SHARDS;
        lock(keys.iter().map(|(number, _)| *number), held)?;
        let items: Vec<_> = find_items(&keys, held).collect();
        let is_same = name != b"SORT" || items.first().is_some_and(|item| has_order(item.value()));
        let first_end = items.iter().map(|item| item.expiry());
        let first_end = first_end.filter(|expiry| *expiry != NEVER).min();
        is_same.then_some(())?;
        held.collect();
        held.is_noted_later = true;
        Some(Repeated {
            written: rewrite(name, request, target)?,
            is_unknown: name == b"PFMERGE",
            keys,
            first_end: first_end.unwrap_or(i64::MAX),
        })
    }

    fn is_known(&self, held: &Locks) -> bool {
        !self.is_unknown && !find_items(&self.keys, held).any(valkey_words::has_paths)
    }

    fn can_be_sent(&self, held: &Locks) -> bool {
        now() < self.first_end
            && replicas::are_copied()
            && (!backlog::is_on() || self.is_known(held))
    }

    pub fn note(self, held: &mut Locks) -> Option<()> {
        held.is_noted_later = false;
        self.can_be_sent(held).then_some(())?;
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
