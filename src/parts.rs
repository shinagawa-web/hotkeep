use crate::field_expiry::is_past;
use crate::stream::{Id, Stream};
use crate::stream_groups::Removed;
use crate::streams::{find_new_id, read_id, read_streams, settle_trim};
use crate::{
    Group, Hash, Item, Key, Locks, NEVER, SHARDS, Table, View, backlog, commands, find_shard, geo,
    hash_key, keys, lists, now, parse_number, read_buffered, repeated,
    replicas::{self, write_request},
    valkey_words,
};

pub const PART_OF_GROUP: &[u8] = b"HOTKEEP.GROUP";
const REPEATED: [&[u8]; 35] = [
    PART_OF_GROUP,
    b"APPEND",
    b"BITFIELD",
    b"GEOADD",
    b"HMSET",
    b"HSET",
    b"LINSERT",
    b"LPOP",
    b"LPUSH",
    b"LPUSHX",
    b"LREM",
    b"LSET",
    b"LTRIM",
    b"PFADD",
    b"PFCOUNT",
    b"RPOP",
    b"RPUSH",
    b"RPUSHX",
    b"SADD",
    b"SETBIT",
    b"SETRANGE",
    b"SREM",
    b"XACK",
    b"XACKDEL",
    b"XDEL",
    b"XDELEX",
    b"XGROUP",
    b"XSETID",
    b"ZADD",
    b"ZPOPMAX",
    b"ZPOPMIN",
    b"ZREM",
    b"ZREMRANGEBYLEX",
    b"ZREMRANGEBYRANK",
    b"ZREMRANGEBYSCORE",
];
const REWRITTEN: [&[u8]; 28] = [
    b"BLMOVE",
    b"BLMPOP",
    b"BLPOP",
    b"BRPOP",
    b"BRPOPLPUSH",
    b"BZMPOP",
    b"BZPOPMAX",
    b"BZPOPMIN",
    b"HDEL",
    b"HGETDEL",
    b"HGETEX",
    b"HINCRBY",
    b"HINCRBYFLOAT",
    b"HPERSIST",
    b"HSETEX",
    b"HSETNX",
    b"LMOVE",
    b"LMPOP",
    b"RPOPLPUSH",
    b"SMOVE",
    b"SPOP",
    b"XADD",
    b"XAUTOCLAIM",
    b"XCLAIM",
    b"XREADGROUP",
    b"ZINCRBY",
    b"ZMPOP",
    b"XTRIM",
];
const AS_CAME: [&[u8]; 5] = [b"HDEL", b"HGETDEL", b"HINCRBY", b"HSETNX", b"ZINCRBY"];
const EMPTYING: [&[u8]; 22] = [
    b"BLMPOP",
    b"BLPOP",
    b"BRPOP",
    b"BZMPOP",
    b"BZPOPMAX",
    b"BZPOPMIN",
    b"HDEL",
    b"HGETDEL",
    b"LMPOP",
    b"LPOP",
    b"LREM",
    b"LTRIM",
    b"RPOP",
    b"SPOP",
    b"SREM",
    b"ZMPOP",
    b"ZPOPMAX",
    b"ZPOPMIN",
    b"ZREM",
    b"ZREMRANGEBYLEX",
    b"ZREMRANGEBYRANK",
    b"ZREMRANGEBYSCORE",
];
const OVERWRITING: [&[u8]; 3] = [b"BITFIELD", b"SETBIT", b"SETRANGE"];
const FIELD_EXPIRING: [&[u8]; 4] = [b"HEXPIRE", b"HEXPIREAT", b"HPEXPIRE", b"HPEXPIREAT"];
const EXPIRING: [&[u8]; 6] = [
    b"EXPIRE",
    b"EXPIREAT",
    b"GETEX",
    b"PERSIST",
    b"PEXPIRE",
    b"PEXPIREAT",
];

pub struct Command {
    words: Vec<Key>,
    written: Option<Vec<u8>>,
    keys: Vec<Before>,
}

struct Before {
    key: Key,
    is_new: bool,
    expiry: i64,
    length: usize,
    first_end: i64,
    last: Id,
    fields: Vec<Key>,
    removed: Option<Removed>,
}

fn is_short(name: &[u8], request: &[Key]) -> bool {
    match name {
        _ if repeated::moves_as_one(name) => false,
        b"XADD" => request.get(2..).and_then(find_new_id).is_some(),
        _ => [&REPEATED[..], &REWRITTEN, &EXPIRING, &FIELD_EXPIRING]
            .iter()
            .any(|names| names.contains(&name)),
    }
}

fn find_fields(words: &[Key]) -> Option<usize> {
    let is_start = |word: &Key| word.eq_ignore_ascii_case(b"FIELDS");
    Some(words.iter().skip(2).position(is_start)? + 4)
}

fn find_removable(value: View, name: &[u8], request: &[Key]) -> Option<Vec<Key>> {
    let step = match name {
        b"HSETEX" => 2,
        _ => (name == b"HGETEX" || FIELD_EXPIRING.contains(&name)).then_some(1)?,
    };
    let (hash, mut found) = (value.hash()?, Vec::new());
    for field in request.get(find_fields(request)?..)?.iter().step_by(step) {
        if hash.find(field).is_some() && !found.contains(field) {
            found.push(field.clone());
        }
    }
    Some(found)
}

fn can_be_short(item: &Item, name: &[u8]) -> bool {
    let is_broken = OVERWRITING.contains(&name) && valkey_words::is_hyperloglog(item);
    EXPIRING.contains(&name) || (item.is_unexpired() && !is_broken)
}

fn length(value: View) -> usize {
    value.group().map_or(0, Group::len)
}

fn stream(value: View<'_>) -> Option<&Stream> {
    match value.group() {
        Ok(Group::Stream(stream)) => Some(stream),
        _ => None,
    }
}

fn find_new(value: View, words: &[Key], in_front: bool) -> Option<Key> {
    Some(match value.group() {
        Ok(Group::SortedSet(set)) => format!("{:e}", set.score(&words[3])?).into_bytes().into(),
        Ok(Group::List(list)) if in_front => (&*list.get(0)?).into(),
        Ok(Group::List(list)) => (&*list.get(list.len() - 1)?).into(),
        _ => value.hash()?.get(&words[2])?.into(),
    })
}

fn last_read(value: View, request: &[Key]) -> Option<Id> {
    let read = read_streams(b"XREADGROUP", request).ok()?;
    Some(stream(value)?.groups.get(&**read.group?[0])?.last())
}

fn read_ids(words: &[Key]) -> Vec<Id> {
    let ids = words.iter().map_while(|word| read_id(word, 0).ok());
    ids.collect()
}

fn take_line(rest: &mut &[u8]) -> Option<(u8, usize)> {
    let end = rest.iter().position(|byte| *byte == b'\n')?;
    let (line, after) = rest.split_at(end + 1);
    *rest = after;
    let length = parse_number(&line[1..end - 1], 0..=i64::MAX)?;
    Some((line[0], length as usize))
}

fn take_first<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (kind, length) = take_line(rest)?;
    if kind == b'$' {
        let (text, after) = rest.split_at(length + 2);
        *rest = after;
        return Some(&text[..length]);
    }
    let parts: Vec<_> = (0..length).map(|_| take_first(rest)).collect();
    *parts.first()?
}

fn read_claimed(mut reply: &[u8]) -> Option<Vec<Id>> {
    take_line(&mut reply)?;
    take_first(&mut reply)?;
    let mut ids = Vec::new();
    for _ in [b"claimed", b"deleted"] {
        let (_, count) = take_line(&mut reply)?;
        ids.extend((0..count).filter_map(|_| read_id(take_first(&mut reply)?, 0).ok()));
    }
    Some(ids)
}

impl Before {
    fn read(table: &Table, key: &Key, name: &[u8], request: &[Key]) -> Option<Before> {
        let Some(position) = table.find(hash_key(key), key) else {
            return Before::read_missing(table, key);
        };
        let item = &table.rows.items[position];
        let is_short = can_be_short(item, name) && !table.dirty.contains(key);
        let last = (name == b"XREADGROUP").then(|| last_read(item.value(), request));
        is_short.then(|| Before {
            key: key.clone(),
            is_new: false,
            expiry: item.expiry(),
            length: length(item.value()),
            first_end: item.value().first_expiry(),
            last: last.flatten().unwrap_or_default(),
            fields: find_removable(item.value(), name, request).unwrap_or_default(),
            removed: stream(item.value()).and_then(|stream| Removed::read(stream, name, request)),
        })
    }

    fn read_missing(table: &Table, key: &Key) -> Option<Before> {
        (!table.dirty.contains(key) && replicas::are_all_of_valkey()).then(|| Before {
            key: key.clone(),
            is_new: true,
            expiry: NEVER,
            length: 0,
            first_end: NEVER,
            last: Id::default(),
            fields: Vec::new(),
            removed: None,
        })
    }

    fn was_emptied(&self, name: &[u8]) -> bool {
        let has_ended = || is_past(self.first_end, now());
        let is_removed = !self.fields.is_empty() && !has_ended();
        let is_known = !self.is_new && (is_removed || EMPTYING.contains(&name));
        let is_kept = self.expiry == NEVER || now() < self.expiry;
        is_known && is_kept && replicas::are_all_of_valkey()
    }
}

pub fn join(name: &[u8], words: &[&[u8]]) -> Option<Vec<u8>> {
    let mut request = Vec::new();
    write_request(&[&[name], words].concat(), &mut request);
    Some(request)
}

pub fn write(name: &[u8], request: &[Key]) -> Vec<u8> {
    let mut words: Vec<_> = request.iter().map(|word| &**word).collect();
    words[0] = name;
    let mut written = Vec::new();
    write_request(&words, &mut written);
    written
}

pub fn lock(mut numbers: impl Iterator<Item = usize>, held: &mut Locks) -> Option<()> {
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

fn remove_members(key: &Key, reply: &[u8]) -> Option<Vec<u8>> {
    write_fields(&[b"SREM", key], read_members(reply)?.iter())
}

fn is_as_came(name: &[u8], keys: &[Before]) -> bool {
    let is_plain = |before: &Before| before.first_end == NEVER;
    AS_CAME.contains(&name) && keys.iter().all(is_plain) && replicas::are_all_of_valkey()
}

fn write_whole(name: &[u8], request: &[Key], keys: &[Before]) -> Option<Vec<u8>> {
    if name == b"GEOADD" && replicas::are_all_of_valkey() {
        return Some(write(b"ZADD", &geo::to_scores(request)?));
    }
    (REPEATED.contains(&name) || is_as_came(name, keys)).then(|| write(name, request))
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
        let keys: Vec<_> = match name {
            PART_OF_GROUP => vec![&request[1]],
            _ => commands::find_valid_keys(name, request)?.collect(),
        };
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
            let written = write_whole(name, request, &keys);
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

    pub fn note(mut self, name: &[u8], held: &mut Locks, reply: &[u8]) -> Option<()> {
        held.is_noted_later = false;
        let mut written = self.written.take();
        for before in &self.keys {
            let hash = hash_key(&before.key);
            let number = held.database * SHARDS + find_shard(hash);
            let place = held.tables.find(number).ok()?;
            let table = held.tables.at(place);
            if !table.dirty.contains(&before.key) {
                continue;
            }
            let Some(position) = table.find(hash, &before.key) else {
                if before.was_emptied(name)
                    && let Some(request) = self.empty(before, reply, &mut written)
                {
                    table.dirty.remove(&before.key);
                    held.changes.select(held.database);
                    valkey_words::add_emptying(&mut held.changes, &before.key, request);
                }
                continue;
            };
            if let Some(request) =
                self.shorten(before, &table.rows.items[position], reply, &mut written)
            {
                held.changes.collect_ended(table);
                table.dirty.remove(&before.key);
                held.changes.select(held.database);
                let item = &table.rows.items[position];
                if before.is_new {
                    valkey_words::add_new(&mut held.changes, name, item, request);
                } else if backlog::is_on() {
                    valkey_words::add_written(
                        &mut held.changes,
                        name,
                        item,
                        request,
                        before.removed.as_ref(),
                    );
                } else {
                    held.changes.add_written(request);
                }
            }
        }
        Some(())
    }

    fn empty(
        &self,
        before: &Before,
        reply: &[u8],
        written: &mut Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        let pop = || match &*self.words[0] {
            _ if !before.fields.is_empty() => {
                write_fields(&[b"HDEL", &before.key], before.fields.iter())
            }
            b"SPOP" if self.words.len() > 2 => None,
            b"SPOP" => remove_members(&before.key, reply),
            b"BLPOP" | b"BRPOP" | b"BZPOPMAX" | b"BZPOPMIN" => {
                join(&self.words[0][1..], &[&before.key])
            }
            name => {
                (!AS_CAME.contains(&name)).then_some(())?;
                let count = before.length.to_string();
                join(find_pop(&self.words)?, &[&before.key, count.as_bytes()])
            }
        };
        written.take().or_else(pop)
    }

    fn shorten(
        &self,
        before: &Before,
        item: &Item,
        reply: &[u8],
        written: &mut Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        let (words, key, value) = (&self.words, &before.key, item.value());
        let changes_expiry = |name: &Key| EXPIRING.contains(&&**name);
        let is_same = item.expiry() == before.expiry || words.first().is_some_and(changes_expiry);
        is_same.then_some(())?;
        if written.is_some() {
            return written.take();
        }
        match &*words[0] {
            name if EXPIRING.contains(&name) => write_end(key, item.expiry()),
            b"HPERSIST" => self.change_fields(key, value.hash()?, reply),
            name if FIELD_EXPIRING.contains(&name) => self.change_fields(key, value.hash()?, reply),
            b"HGETEX" => {
                let fields = &words[find_fields(words)?..];
                if length(value) < before.length {
                    return write_removed(key, value.hash()?, fields);
                }
                write_ends(key, value.hash()?, fields.iter().collect())
            }
            b"HDEL" => write_removed(key, value.hash()?, &words[2..]),
            b"HGETDEL" => write_removed(key, value.hash()?, &words[find_fields(words)?..]),
            b"HSETEX" => self.set_fields(before, value.hash()?),
            b"HSETNX" => join(b"HSET", &[key, &words[2], &words[3]]),
            b"XADD" => self.add_entry(stream(value)?),
            b"XTRIM" => {
                let trim = settle_trim(&words[2..], stream(value)?);
                write_fields(&[b"XTRIM", key], trim.iter())
            }
            b"XREADGROUP" => self.read_group(before, stream(value)?),
            b"XCLAIM" => write_part(
                key,
                stream(value)?,
                [&words[2], &words[3]],
                &read_ids(&words[5..]),
            ),
            b"XAUTOCLAIM" => write_part(
                key,
                stream(value)?,
                [&words[2], &words[3]],
                &read_claimed(reply)?,
            ),
            b"SPOP" => remove_members(key, reply),
            b"SMOVE" => {
                let name = [&b"SADD"[..], b"SREM"][usize::from(*key == words[1])];
                join(name, &[key, &words[3]])
            }
            b"HINCRBY" | b"HINCRBYFLOAT" => {
                let new = find_new(value, words, false)?;
                let hash = value.hash()?;
                let expiry = hash.expiry(hash.find(&words[2])?);
                if expiry == NEVER {
                    return join(b"HSET", &[key, &words[2], &new]);
                }
                let expiry = expiry.to_string();
                let start: [&[u8]; 5] = [key, b"PXAT", expiry.as_bytes(), b"FIELDS", b"1"];
                join(b"HSETEX", &[&start[..], &[&words[2], &new]].concat())
            }
            b"ZINCRBY" => join(b"ZADD", &[key, &find_new(value, words, false)?, &words[3]]),
            b"LMOVE" | b"BLMOVE" | b"RPOPLPUSH" | b"BRPOPLPUSH" => self.move_value(key, value),
            b"LMPOP" | b"BLMPOP" | b"ZMPOP" | b"BZMPOP" => pop(find_pop(words)?, before, value),
            name => join(&name[1..], &[key]),
        }
    }

    fn add_entry(&self, stream: &Stream) -> Option<Vec<u8>> {
        let (start, words) = self.words.split_at(2);
        let new = find_new_id(words)?;
        let id = stream.last.text().into();
        let trim = settle_trim(words, stream);
        let words = trim.iter().chain([&id]).chain(&new[1..]);
        write_fields(&[&start[0], &start[1]], words)
    }

    fn change_fields(&self, key: &[u8], hash: &Hash, reply: &[u8]) -> Option<Vec<u8>> {
        let results = reply.split(|byte| *byte == b'\n').skip(1);
        let fields = self.words[find_fields(&self.words)?..].iter().zip(results);
        let changed =
            fields.filter(|(_, result)| [b":1\r", b":2\r"].iter().any(|one| result == one));
        write_ends(key, hash, changed.map(|(field, _)| field).collect())
    }

    fn set_fields(&self, before: &Before, hash: &Hash) -> Option<Vec<u8>> {
        let key: &[u8] = &before.key;
        let start = find_fields(&self.words)?;
        let (options, pairs) = self.words.split_at(start);
        let Some(place) = hash.find(&pairs[0]) else {
            return write_fields(&[b"HDEL", key], pairs.iter().step_by(2));
        };
        let keeps = |word: &Key| word.eq_ignore_ascii_case(b"KEEPTTL");
        let expiry = hash.expiry(place).to_string();
        let mut fields = pairs.iter().step_by(2);
        let time: &[&[u8]] = if options.iter().skip(2).any(keeps) {
            (!is_past(before.first_end, now())).then_some(())?;
            &[b"KEEPTTL"]
        } else if fields.all(|field| expires_never(hash, field)) {
            &[]
        } else {
            &[b"PXAT", expiry.as_bytes()]
        };
        let start = [
            &[b"HSETEX", key],
            time,
            &[&*options[start - 2], &*options[start - 1]],
        ]
        .concat();
        write_fields(&start, pairs.iter())
    }

    fn read_group(&self, before: &Before, stream: &Stream) -> Option<Vec<u8>> {
        let read = read_streams(b"XREADGROUP", &self.words).ok()?;
        let [name, consumer] = read.group?;
        let group = stream.groups.get(&**name)?;
        let is_new = |id: &Key| **id == *b">";
        let count = [read.count, usize::MAX][usize::from(read.ids.iter().any(is_new))];
        let mut ids = Vec::new();
        for (key, id) in read.keys.iter().zip(read.ids) {
            if *key == before.key {
                ids.extend(match read_id(id, 0) {
                    Ok(after) => group.find_own(consumer, after, Id::LAST, count),
                    Err(_) => group.find_own(consumer, before.last, group.last(), usize::MAX),
                });
            }
        }
        write_part(&before.key, stream, [name, consumer], &ids)
    }

    fn move_value(&self, key: &Key, value: View) -> Option<Vec<u8>> {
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

fn write_part(
    key: &[u8],
    stream: &Stream,
    [name, consumer]: [&Key; 2],
    ids: &[Id],
) -> Option<Vec<u8>> {
    let group = stream.groups.get(&**name)?;
    let part = group.part(consumer, ids)?;
    let taken = ids.iter().filter(|id| !group.is_pending(id));
    let taken: Vec<_> = taken.map(|id| id.text()).collect();
    let taken: Vec<_> = taken.iter().map(|id| &**id).collect();
    join(PART_OF_GROUP, &[&[key, name, &part], &taken[..]].concat())
}

fn write_end(key: &[u8], expiry: i64) -> Option<Vec<u8>> {
    match expiry {
        NEVER => join(b"PERSIST", &[key]),
        _ => join(b"PEXPIREAT", &[key, expiry.to_string().as_bytes()]),
    }
}

fn write_fields<'a>(start: &[&'a [u8]], fields: impl Iterator<Item = &'a Key>) -> Option<Vec<u8>> {
    let fields: Vec<_> = fields.map(|field| &**field).collect();
    join(start[0], &[&start[1..], &fields].concat())
}

fn write_removed(key: &[u8], hash: &Hash, fields: &[Key]) -> Option<Vec<u8>> {
    let removed = fields.iter().filter(|field| hash.find(field).is_none());
    write_fields(&[b"HDEL", key], removed)
}

fn expires_never(hash: &Hash, field: &[u8]) -> bool {
    let place = hash.find(field);
    place.is_some_and(|place| hash.expiry(place) == NEVER)
}

fn write_ends(key: &[u8], hash: &Hash, fields: Vec<&Key>) -> Option<Vec<u8>> {
    let find_end = |field: &Key| Some(hash.expiry(hash.find(field)?));
    let ends = || fields.iter().filter_map(|field| find_end(field));
    let Some(last) = ends().find(|end| *end == NEVER).or_else(|| ends().max()) else {
        return write_fields(&[b"HDEL", key], fields.into_iter());
    };
    let changed = fields.iter().copied();
    let changed: Vec<_> = changed
        .filter(|field| find_end(field) == Some(last))
        .collect();
    let count = changed.len().to_string();
    let expiry = last.to_string();
    let end = [b"FIELDS", count.as_bytes()];
    let start = match last {
        NEVER => [&[b"HPERSIST", key][..], &end].concat(),
        _ => [&[b"HPEXPIREAT", key, expiry.as_bytes()][..], &end].concat(),
    };
    write_fields(&start, changed.into_iter())
}

fn pop(name: &[u8], before: &Before, value: View) -> Option<Vec<u8>> {
    let count = before.length.checked_sub(length(value))?.to_string();
    join(name, &[&before.key, count.as_bytes()])
}
