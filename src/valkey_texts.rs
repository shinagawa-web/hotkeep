use crate::parts::lock;
use crate::replicas::{self, Changes};
use crate::valkey_words::is_hyperloglog;
use crate::{
    Item, Key, Locks, NEVER, SHARDS, View, commands, find_shard, hash_key, now, parse_number,
};

const COUNTING: [&[u8]; 4] = [b"DECR", b"DECRBY", b"INCR", b"INCRBY"];
const TIMES: [&[u8]; 4] = [b"EX", b"EXAT", b"PX", b"PXAT"];

pub struct Texts {
    words: Vec<Key>,
    times: Vec<usize>,
    keys: Vec<(usize, Key)>,
}

fn is_one_of(word: &[u8], names: &[&[u8]]) -> bool {
    names.iter().any(|name| word.eq_ignore_ascii_case(name))
}

fn leave_out_get(request: &[Key]) -> Option<Vec<Key>> {
    let (start, mut options) = request.split_at_checked(3)?;
    let mut words = start.to_vec();
    while let Some((option, rest)) = options.split_first() {
        let length = 1 + usize::from(is_one_of(option, &[b"IFEQ", b"IFNE"]));
        if !is_one_of(option, &[b"GET"]) {
            words.extend(options.iter().take(length).cloned());
        }
        options = rest.get(length - 1..)?;
        (!is_one_of(option, &TIMES)).then_some(())?;
    }
    Some(words)
}

fn find_times(request: &[Key]) -> Option<Vec<usize>> {
    let count = parse_number(request.get(1)?, 1..=i64::from(i32::MAX))? as usize;
    let places = 2 + 2 * count..request.len();
    let is_time = |place: &usize| is_one_of(&request[*place], &TIMES);
    Some(places.filter(is_time).collect())
}

impl Texts {
    pub fn read(name: &[u8], request: &[Key], held: &mut Locks) -> Option<Texts> {
        if !replicas::are_all_of_valkey() {
            return None;
        }
        let mut words = match name {
            b"SET" => leave_out_get(request)?,
            b"MSETEX" | b"SETNX" => request.to_vec(),
            _ if COUNTING.contains(&name) => request.to_vec(),
            _ => return None,
        };
        let times = match name {
            b"MSETEX" => find_times(request)?,
            _ => Vec::new(),
        };
        words[0] = name.into();
        let first = held.database * SHARDS;
        let place = |key: &Key| (first + find_shard(hash_key(key)), key.clone());
        let keys: Vec<_> = commands::find_valid_keys(name, request)?
            .map(place)
            .collect();
        lock(keys.iter().map(|(number, _)| *number), held)?;
        (name != b"MSETEX" || replicas::are_copied()).then_some(())?;
        let is_known = |(number, key): &(usize, Key)| can_repeat(held, *number, key);
        keys.iter().all(is_known).then_some(())?;
        held.is_noted_later = true;
        Some(Texts { times, words, keys })
    }

    pub fn note(mut self, held: &mut Locks) -> Option<()> {
        held.is_noted_later = false;
        let items: Option<Vec<_>> = self.keys.iter().map(|place| find(held, place)).collect();
        let items = items?;
        let end = items.first()?.expiry();
        let mut whole = Changes::default();
        items.iter().for_each(|item| whole.put(item));
        for time in self.times {
            self.words[time] = b"PXAT"[..].into();
            self.words[time + 1] = end.to_string().into_bytes().into();
        }
        let mut for_valkey = Changes::default();
        let words: Vec<_> = self.words.iter().map(|word| &**word).collect();
        for_valkey.add(&words);
        for (number, key) in &self.keys {
            let place = held.tables.find(*number).ok()?;
            held.tables.at(place).dirty.remove(key);
        }
        held.changes.select(held.database);
        held.changes
            .add_both(for_valkey, |changes| changes.append(whole));
        Some(())
    }
}

fn can_repeat(held: &Locks, number: usize, key: &Key) -> bool {
    held.tables.get(number).is_some_and(|table| {
        let found = table.find(hash_key(key), key);
        let is_kept = |position: usize| {
            let item = &table.rows.items[position];
            item.is_unexpired() && !is_hyperloglog(item)
        };
        !table.dirty.contains(key) && found.is_none_or(is_kept)
    })
}

fn find<'a>(held: &'a Locks, (number, key): &(usize, Key)) -> Option<&'a Item> {
    let table = held.tables.get(*number)?;
    let item = &table.rows.items[table.find(hash_key(key), key)?];
    let is_kept = item.expiry() == NEVER || now() < item.expiry();
    let is_text = matches!(item.value(), View::Text(_)) && !is_hyperloglog(item);
    (table.dirty.contains(key) && is_kept && is_text).then_some(item)
}
