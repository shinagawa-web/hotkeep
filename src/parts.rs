use crate::stream::{Id, Stream};
use crate::streams::{find_new_id, read_streams};
use crate::{
    Group, Item, Key, Locks, NEVER, SHARDS, Table, Value, commands, find_shard, hash_key, keys,
    lists, parse_number, read_buffered,
    replicas::{self, write_request},
};

pub const PART_OF_GROUP: &[u8] = b"HOTKEEP.GROUP";
const REPEATED: [&[u8]; 27] = [
    b"APPEND",
    b"HDEL",
    b"HSET",
    b"HSETNX",
    b"LINSERT",
    b"LPOP",
    b"LPUSH",
    b"LPUSHX",
    b"LREM",
    b"LSET",
    b"LTRIM",
    b"RPOP",
    b"RPUSH",
    b"RPUSHX",
    b"SADD",
    b"SETBIT",
    b"SETRANGE",
    b"SREM",
    b"XACK",
    b"XDEL",
    b"ZADD",
    b"ZPOPMAX",
    b"ZPOPMIN",
    b"ZREM",
    b"ZREMRANGEBYLEX",
    b"ZREMRANGEBYRANK",
    b"ZREMRANGEBYSCORE",
];
const REWRITTEN: [&[u8]; 20] = [
    b"BLMOVE",
    b"BLMPOP",
    b"BLPOP",
    b"BRPOP",
    b"BRPOPLPUSH",
    b"BZMPOP",
    b"BZPOPMAX",
    b"BZPOPMIN",
    b"HINCRBY",
    b"HINCRBYFLOAT",
    b"LMOVE",
    b"LMPOP",
    b"RPOPLPUSH",
    b"SMOVE",
    b"SPOP",
    b"XADD",
    b"XREADGROUP",
    b"ZINCRBY",
    b"ZMPOP",
    b"XTRIM",
];
const FIELD_EXPIRING: [&[u8]; 4] = [b"HEXPIRE", b"HEXPIREAT", b"HPEXPIRE", b"HPEXPIREAT"];
const EXPIRING: [&[u8]; 4] = [b"EXPIRE", b"EXPIREAT", b"PEXPIRE", b"PEXPIREAT"];

pub struct Command {
    words: Vec<Key>,
    written: Option<Vec<u8>>,
    keys: Vec<Before>,
}

struct Before {
    key: Key,
    expiry: i64,
    length: usize,
    last: Id,
}

fn is_short(name: &[u8], request: &[Key]) -> bool {
    match name {
        b"XADD" => request.get(2..).and_then(find_new_id).is_some(),
        _ => [&REPEATED[..], &REWRITTEN, &EXPIRING, &FIELD_EXPIRING]
            .iter()
            .any(|names| names.contains(&name)),
    }
}

fn find_fields(words: &[Key]) -> Option<&[Key]> {
    let is_start = |word: &Key| word.eq_ignore_ascii_case(b"FIELDS");
    let start = words.iter().skip(3).position(is_start)?;
    words.get(start + 5..)
}

fn have_no_expiry(value: &Value, request: &[Key]) -> Option<bool> {
    let hash = value.hash()?;
    let mut places = find_fields(request)?.iter().map(|field| hash.find(field));
    Some(places.all(|place| place.is_none_or(|place| hash.expiry(place) == NEVER)))
}

fn can_be_short(item: &Item, name: &[u8], request: &[Key]) -> bool {
    if EXPIRING.contains(&name) {
        return true;
    }
    let is_kept = if FIELD_EXPIRING.contains(&name) {
        have_no_expiry(&item.value, request).unwrap_or(false)
    } else {
        item.value.first_expiry() == NEVER
    };
    is_kept && item.is_present()
}

fn length(value: &Value) -> usize {
    value.group().map_or(0, Group::len)
}

fn stream(value: &Value) -> Option<&Stream> {
    match value.group() {
        Ok(Group::Stream(stream)) => Some(stream),
        _ => None,
    }
}

fn find_new(value: &Value, words: &[Key], in_front: bool) -> Option<Key> {
    Some(match value.group() {
        Ok(Group::SortedSet(set)) => format!("{:e}", set.score(&words[3])?).into_bytes().into(),
        Ok(Group::List(list)) if in_front => list.get(0)?.into(),
        Ok(Group::List(list)) => list.get(list.len() - 1)?.into(),
        _ => value.hash()?.get(&words[2])?.into(),
    })
}

fn last_read(value: &Value, request: &[Key]) -> Option<Id> {
    let read = read_streams(b"XREADGROUP", request).ok()?;
    let is_new = read.ids.iter().all(|id| **id == *b">");
    let group = stream(value)?.groups.get(&**read.group?[0])?;
    is_new.then(|| group.last())
}

impl Before {
    fn read(table: &Table, key: &Key, name: &[u8], request: &[Key]) -> Option<Before> {
        let item = &table.rows.items[table.find(hash_key(key), key)?];
        let is_short = can_be_short(item, name, request) && !table.dirty.contains(key);
        let last = (name == b"XREADGROUP").then(|| last_read(&item.value, request));
        is_short.then(|| Before {
            key: key.clone(),
            expiry: item.expiry(),
            length: length(&item.value),
            last: last.flatten().unwrap_or_default(),
        })
    }
}

fn join(name: &[u8], words: &[&[u8]]) -> Option<Vec<u8>> {
    let mut request = Vec::new();
    write_request(&[&[name], words].concat(), &mut request);
    Some(request)
}

fn write(name: &[u8], request: &[Key]) -> Vec<u8> {
    let mut words: Vec<_> = request.iter().map(|word| &**word).collect();
    words[0] = name;
    let mut written = Vec::new();
    write_request(&words, &mut written);
    written
}

fn lock(mut numbers: impl Iterator<Item = usize>, held: &mut Locks) -> Option<()> {
    let first = numbers.next()?;
    match numbers.next() {
        None => keys::lock_sorted([first].into_iter(), held),
        Some(second) => {
            let numbers = [first, second].into_iter().chain(numbers);
            keys::lock_tables(numbers.collect(), held)
        }
    }
}

fn read_members(reply: &[u8]) -> Option<Vec<Key>> {
    let start = [&b""[..], b"*1\r\n"][usize::from(reply.starts_with(b"$"))];
    let mut bytes = [start, reply].concat();
    *bytes.first_mut()? = b'*';
    let mut members = Vec::new();
    read_buffered(&bytes, &mut members)?;
    Some(members)
}

fn find_pop(words: &[Key]) -> Option<&'static [u8]> {
    let first = 1 + usize::from(words[0].starts_with(b"B"));
    let count = parse_number(&words[first], 1..=i64::MAX)? as usize;
    Some(match &*words[first + count + 1].to_ascii_uppercase() {
        b"LEFT" => b"LPOP",
        b"RIGHT" => b"RPOP",
        b"MIN" => b"ZPOPMIN",
        _ => b"ZPOPMAX",
    })
}

impl Command {
    pub fn read(name: &[u8], request: &[Key], held: &mut Locks) -> Option<Command> {
        if !replicas::are_there() || !is_short(name, request) {
            return None;
        }
        let keys: Vec<_> = commands::find_valid_keys(name, request)?.collect();
        let first = held.database * SHARDS;
        let number = |key: &Key| first + find_shard(hash_key(key));
        lock(keys.iter().map(|key| number(key)), held)?;
        let known = keys.iter().filter_map(|key| {
            let table = held.tables.get(number(key))?;
            Before::read(table, key, name, request)
        });
        let keys: Vec<_> = known.collect();
        held.is_noted_later = !keys.is_empty();
        held.is_noted_later.then(|| {
            let written = REPEATED.contains(&name).then(|| write(name, request));
            let words = match written {
                Some(_) => Vec::new(),
                None => [&[name.into()], &request[1..]].concat(),
            };
            Command {
                words,
                written,
                keys,
            }
        })
    }

    pub fn note(mut self, held: &mut Locks, reply: &[u8]) -> Option<()> {
        held.is_noted_later = false;
        let mut written = self.written.take();
        for before in &self.keys {
            let hash = hash_key(&before.key);
            let number = held.database * SHARDS + find_shard(hash);
            let place = held.tables.find(number).ok()?;
            let table = held.tables.at(place);
            if table.dirty.contains(&before.key)
                && let Some(position) = table.find(hash, &before.key)
                && let Some(request) =
                    self.shorten(before, &table.rows.items[position], reply, &mut written)
            {
                table.dirty.remove(&before.key);
                held.changes.select(held.database);
                held.changes.add_written(request);
            }
        }
        Some(())
    }

    fn shorten(
        &self,
        before: &Before,
        item: &Item,
        reply: &[u8],
        written: &mut Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        let (words, key, value) = (&self.words, &before.key, &item.value);
        let changes_expiry = |name: &Key| EXPIRING.contains(&&**name);
        let is_same = item.expiry() == before.expiry || words.first().is_some_and(changes_expiry);
        is_same.then_some(())?;
        if written.is_some() {
            return written.take();
        }
        match &*words[0] {
            b"EXPIRE" | b"EXPIREAT" | b"PEXPIRE" | b"PEXPIREAT" => {
                join(b"PEXPIREAT", &[key, item.expiry().to_string().as_bytes()])
            }
            name if FIELD_EXPIRING.contains(&name) => self.expire_fields(before, value),
            b"XADD" => self.add_entry(stream(value)?),
            b"XTRIM" => {
                let length = stream(value)?.length.to_string();
                join(b"XTRIM", &[key, b"MAXLEN", b"=", length.as_bytes()])
            }
            b"XREADGROUP" => self.read_group(before, value),
            b"SPOP" => {
                let members = read_members(reply)?;
                let members = members.iter().map(|member| &**member);
                join(
                    b"SREM",
                    &[&**key].into_iter().chain(members).collect::<Vec<_>>(),
                )
            }
            b"SMOVE" => {
                let name = [&b"SADD"[..], b"SREM"][usize::from(*key == words[1])];
                join(name, &[key, &words[3]])
            }
            b"HINCRBY" | b"HINCRBYFLOAT" => {
                join(b"HSET", &[key, &words[2], &find_new(value, words, false)?])
            }
            b"ZINCRBY" => join(b"ZADD", &[key, &find_new(value, words, false)?, &words[3]]),
            b"LMOVE" | b"BLMOVE" | b"RPOPLPUSH" | b"BRPOPLPUSH" => self.move_value(key, value),
            b"LMPOP" | b"BLMPOP" | b"ZMPOP" | b"BZMPOP" => pop(find_pop(words)?, before, value),
            name => pop(&name[1..], before, value),
        }
    }

    fn add_entry(&self, stream: &Stream) -> Option<Vec<u8>> {
        let (start, words) = self.words.split_at(2);
        let new = find_new_id(words)?;
        let (id, length) = (stream.last.text(), stream.length.to_string());
        let trim = [&b"MAXLEN"[..], b"=", length.as_bytes()];
        let trim = &trim[..trim.len() * usize::from(new.len() < words.len())];
        let pairs: Vec<_> = new[1..].iter().map(|word| &**word).collect();
        join(&start[0], &[&[&*start[1]], trim, &[&*id], &pairs].concat())
    }

    fn expire_fields(&self, before: &Before, value: &Value) -> Option<Vec<u8>> {
        let hash = value.hash().filter(|hash| hash.len() == before.length)?;
        let expiry = |field: &Key| Some(hash.expiry(hash.find(field)?));
        let fields = find_fields(&self.words)?.iter();
        let is_set = |field: &&Key| expiry(field).is_some_and(|expiry| expiry != NEVER);
        let fields: Vec<_> = fields.filter(is_set).map(|field| &**field).collect();
        let expiry = expiry(&(*fields.first()?).into())?.to_string();
        let count = fields.len().to_string();
        let start = [&*before.key, expiry.as_bytes(), b"FIELDS", count.as_bytes()];
        join(b"HPEXPIREAT", &[&start, &*fields].concat())
    }

    fn read_group(&self, before: &Before, value: &Value) -> Option<Vec<u8>> {
        let [name, consumer] = read_streams(b"XREADGROUP", &self.words).ok()?.group?;
        let group = stream(value)?.groups.get(&**name)?;
        let part = group.part(consumer, before.last)?;
        join(PART_OF_GROUP, &[&before.key, name, &part])
    }

    fn move_value(&self, key: &Key, value: &Value) -> Option<Vec<u8>> {
        let words = &self.words;
        let [from_front, to_front] = match &*words[0] {
            b"RPOPLPUSH" | b"BRPOPLPUSH" => [false, true],
            _ => lists::read_ends([&words[3], &words[4]]).ok()?,
        };
        let push = [&b"RPUSH"[..], b"LPUSH"][usize::from(to_front)];
        let take = [&b"RPOP"[..], b"LPOP"][usize::from(from_front)];
        if words[1] == words[2] {
            let ends =
                [from_front, to_front].map(|front| [&b"RIGHT"[..], b"LEFT"][usize::from(front)]);
            join(b"LMOVE", &[key, key, ends[0], ends[1]])
        } else if *key == words[1] {
            join(take, &[key])
        } else {
            join(push, &[key, &find_new(value, words, to_front)?])
        }
    }
}

fn pop(name: &[u8], before: &Before, value: &Value) -> Option<Vec<u8>> {
    let count = before.length.checked_sub(length(value))?.to_string();
    join(name, &[&before.key, count.as_bytes()])
}
