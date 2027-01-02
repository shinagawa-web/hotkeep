use std::collections::BTreeMap;
use std::io::Write;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::sync::Arc;

use crate::blocking::nothing;
use crate::commands::find_valid_keys;
use crate::stream::{Entry, Id, Stream};
use crate::streams::{
    NO_KEY, change, look, note_news, read_end, read_id, read_number, read_start, read_streams,
    write_found, write_name,
};
use crate::{
    ERROR_LIMIT, Key, Locks, Outcome, SYNTAX_ERROR, Table, allocated, bulk, events, missing, now,
    parse_number, server, shorten, values, wrong_number,
};

pub const NAMES: [&[u8]; 7] = [
    b"XACK",
    b"XACKDEL",
    b"XAUTOCLAIM",
    b"XCLAIM",
    b"XDELEX",
    b"XGROUP",
    b"XPENDING",
];
const LARGEST_COUNT: i64 = i64::MAX / 16;
const GROUP_HELP: &str = "*17\r\n\
    +XGROUP <subcommand> [<arg> [value] [opt] ...]. Subcommands are:\r\n\
    +CREATE <key> <groupname> <id|$> [option]\r\n\
    +    Create a new consumer group. Options are:\r\n\
    +    * MKSTREAM\r\n\
    +      Create the empty stream if it does not exist.\r\n\
    +    * ENTRIESREAD entries_read\r\n\
    +      Set the group's entries_read counter (internal use).\r\n\
    +CREATECONSUMER <key> <groupname> <consumer>\r\n\
    +    Create a new consumer in the specified group.\r\n\
    +DELCONSUMER <key> <groupname> <consumer>\r\n\
    +    Remove the specified consumer.\r\n\
    +DESTROY <key> <groupname>\r\n\
    +    Remove the specified group.\r\n\
    +SETID <key> <groupname> <id|$> [ENTRIESREAD entries_read]\r\n\
    +    Set the current group ID and entries_read counter.\r\n\
    +HELP\r\n\
    +    Print this help.\r\n";
const INFO_HELP: &str = "*9\r\n\
    +XINFO <subcommand> [<arg> [value] [opt] ...]. Subcommands are:\r\n\
    +CONSUMERS <key> <groupname>\r\n\
    +    Show consumers of <groupname>.\r\n\
    +GROUPS <key>\r\n\
    +    Show the stream consumer groups.\r\n\
    +STREAM <key> [FULL [COUNT <count>]\r\n\
    +    Show information about the stream.\r\n\
    +HELP\r\n\
    +    Print this help.\r\n";
const NO_STREAM: &str = "-ERR The XGROUP subcommand requires the key to exist. Note that \
    for CREATE you may want to use the MKSTREAM option to create an empty stream \
    automatically.\r\n";
const GROUP_EXISTS: &str = "-BUSYGROUP Consumer Group name already exists\r\n";
const NEGATIVE_READ: &str = "-ERR value for ENTRIESREAD must be positive or -1\r\n";
const NO_GROUP_OPTION: &str = "-ERR Missing GROUP option for XREADGROUP\r\n";
const IN_READ: &str = " in XREADGROUP with GROUP option";
const COUNT_TOO_SMALL: &str = "-ERR COUNT must be > 0\r\n";
const BAD_ID_COUNT: &str = "-ERR Number of IDs must be a positive integer\r\n";
const CLAIM_COUNT: usize = 100;
const TRIES_FOR_EACH: usize = 10;
const PENDING_MEMORY: usize = 64;
const CONSUMER_MEMORY: usize = 80;

type Answer<T> = Result<T, Vec<u8>>;

#[derive(Clone, Default)]
pub struct Readers {
    last: Id,
    pub read: Option<i64>,
    pub pending: BTreeMap<Id, Pending>,
    pub consumers: BTreeMap<Arc<[u8]>, Consumer>,
    names_memory: usize,
}

#[derive(Clone)]
pub struct Pending {
    pub consumer: Arc<[u8]>,
    pub time: i64,
    pub count: u64,
}

#[derive(Clone)]
pub struct Consumer {
    pub seen: i64,
    pub active: Option<i64>,
    pending: usize,
}

struct Claim {
    least_idle: i64,
    time: i64,
    count: Option<u64>,
    creates: bool,
    only_ids: bool,
}

#[derive(PartialEq)]
enum References {
    Keep,
    Delete,
    Acknowledged,
}

impl Stream {
    pub fn position(&self, id: Id) -> Option<i64> {
        if id == self.last || self.added == 0 || self.length == 0 && id < self.last {
            return Some(self.added as i64);
        }
        let first = self.first_entry()?.id;
        let is_unknown = id > first || id > Id::default() && id <= self.deleted;
        let before = self.added - self.length as u64;
        (!is_unknown).then_some(before as i64 + i64::from(id == first))
    }

    fn lag(&self, group: &Readers) -> Option<i64> {
        if self.length == 0 && group.read.is_some() {
            return Some(0);
        }
        let first = self.first_entry().map_or(Id::default(), |first| first.id);
        if first > group.last {
            let is_start = group.last == Id::default() && first > self.deleted;
            return (is_start || group.last >= self.deleted).then_some(self.length as i64);
        }
        let read = group.read.filter(|_| group.last > self.deleted);
        let read = read.or_else(|| self.position(group.last))?;
        Some((self.added as i64).wrapping_sub(read))
    }

    fn count_pending(&self) -> usize {
        self.groups.values().map(|group| group.pending.len()).sum()
    }

    fn count_parts(&self) -> usize {
        self.length + self.count_pending()
    }

    pub fn count_freed_parts(&self) -> usize {
        self.blocks.len() + self.groups.len() + self.count_pending()
    }

    fn delete(&mut self, id: Id, references: &References) -> i64 {
        let mut groups = self.groups.values();
        if *references == References::Acknowledged
            && groups.any(|group| {
                group.pending.contains_key(&id) || id > group.last && self.find(id).is_some()
            })
        {
            return 2;
        }
        if *references == References::Delete {
            for group in self.groups.values_mut() {
                group.take_pending(&id);
            }
        }
        if self.remove(id) { 1 } else { -1 }
    }
}

impl Readers {
    pub fn memory(&self) -> usize {
        size_of::<Readers>()
            + self.pending.len() * PENDING_MEMORY
            + self.consumers.len() * CONSUMER_MEMORY
            + self.names_memory
    }

    pub fn save(&self, bytes: &mut Vec<u8>) {
        values::write_id(self.last, bytes);
        write_optional(self.read, bytes);
        values::write_number(self.consumers.len() as u64, bytes);
        for (name, consumer) in &self.consumers {
            values::write_bytes(name, bytes);
            values::write_number(consumer.seen as u64, bytes);
            write_optional(consumer.active, bytes);
        }
        let names: Vec<_> = self.consumers.keys().collect();
        values::write_number(self.pending.len() as u64, bytes);
        for (id, pending) in &self.pending {
            let place = names.binary_search(&&pending.consumer).unwrap_or_default();
            values::write_id(*id, bytes);
            values::write_number(place as u64, bytes);
            values::write_number(pending.time as u64, bytes);
            values::write_number(pending.count, bytes);
        }
    }

    pub fn new(last: Id, read: Option<i64>) -> Readers {
        Readers {
            last,
            read,
            ..Readers::default()
        }
    }

    pub fn add_seen(&mut self, name: &[u8], seen: i64, active: Option<i64>) -> Option<Arc<[u8]>> {
        let (name, is_new) = self.see(name);
        let consumer = Consumer {
            seen,
            active,
            pending: 0,
        };
        self.consumers.insert(name.clone(), consumer);
        is_new.then_some(name)
    }

    pub fn add_delivered(&mut self, id: Id, consumer: &Arc<[u8]>, (time, count): (i64, u64)) {
        let pending = Pending {
            consumer: consumer.clone(),
            time,
            count,
        };
        self.put_pending(id, pending);
    }

    pub fn load(rest: &mut &[u8]) -> Option<Readers> {
        let mut group = Readers::new(values::read_id(rest)?, read_optional(rest)?);
        let mut names = Vec::new();
        for _ in 0..values::read_number(rest)? {
            let name = values::read_bytes(rest)?;
            let (seen, active) = (values::read_signed(rest)?, read_optional(rest)?);
            names.push(group.add_seen(&name, seen, active)?);
        }
        for _ in 0..values::read_number(rest)? {
            let id = values::read_id(rest)?;
            let place = values::read_signed(rest)?;
            let pending = Pending {
                consumer: names.get(place as usize)?.clone(),
                time: values::read_signed(rest)?,
                count: values::read_signed(rest)? as u64,
            };
            group.put_pending(id, pending);
        }
        Some(group)
    }

    pub fn last(&self) -> Id {
        self.last
    }

    pub fn is_pending(&self, id: &Id) -> bool {
        self.pending.contains_key(id)
    }

    pub fn find_own(&self, consumer: &[u8], after: Id, last: Id, count: usize) -> Vec<Id> {
        let pending = self.pending.range((Excluded(after), Included(last)));
        let own = pending.filter(|(_, pending)| *pending.consumer == *consumer);
        own.map(|(id, _)| *id).take(count).collect()
    }

    pub fn part(&self, consumer: &[u8], ids: &[Id]) -> Option<Vec<u8>> {
        let (name, known) = self.consumers.get_key_value(consumer)?;
        let pending = ids.iter().filter_map(|id| self.pending.get_key_value(id));
        let own = pending.filter(|(_, pending)| pending.consumer == *name);
        let part = Readers {
            last: self.last,
            read: self.read,
            pending: own.map(|(id, pending)| (*id, pending.clone())).collect(),
            consumers: [(name.clone(), known.clone())].into(),
            names_memory: 0,
        };
        let mut bytes = Vec::new();
        part.save(&mut bytes);
        Some(bytes)
    }

    fn add_part(&mut self, part: Readers, taken: &[Id]) {
        for id in taken {
            self.take_pending(id);
        }
        self.last = part.last;
        self.read = part.read;
        for (name, consumer) in part.consumers {
            self.add_consumer(&name);
            let known = self.consumers.entry(name);
            known.and_modify(|known| {
                known.seen = consumer.seen;
                known.active = consumer.active;
            });
        }
        for (id, pending) in part.pending {
            self.put_pending(id, pending);
        }
    }

    fn add_consumer(&mut self, name: &[u8]) -> bool {
        let is_new = !self.consumers.contains_key(name);
        if is_new {
            let consumer = Consumer {
                seen: now(),
                active: None,
                pending: 0,
            };
            self.names_memory += allocated(name.len());
            self.consumers.insert(name.into(), consumer);
        }
        is_new
    }

    fn see(&mut self, name: &[u8]) -> (Arc<[u8]>, bool) {
        let is_new = self.add_consumer(name);
        if is_new {
            events::add("xgroup-createconsumer");
        }
        let entry = self.consumers.entry(name.into());
        let name = entry.key().clone();
        entry.and_modify(|consumer| consumer.seen = now());
        (name, is_new)
    }

    fn note_active(&mut self, name: &Arc<[u8]>) {
        let entry = self.consumers.entry(name.clone());
        entry.and_modify(|consumer| consumer.active = Some(now()));
    }

    fn remove_consumer(&mut self, name: &[u8]) -> Option<usize> {
        self.consumers.remove(name)?;
        self.names_memory -= allocated(name.len());
        let before = self.pending.len();
        self.pending.retain(|_, pending| *pending.consumer != *name);
        Some(before - self.pending.len())
    }

    fn pending_of(&self, name: &[u8]) -> impl Iterator<Item = (&Id, &Pending)> {
        let pending = self.pending.iter();
        pending.filter(move |(_, pending)| *pending.consumer == *name)
    }

    fn put_pending(&mut self, id: Id, pending: Pending) {
        self.change_count(&pending.consumer, 1);
        if let Some(replaced) = self.pending.insert(id, pending) {
            self.change_count(&replaced.consumer, -1);
        }
    }

    fn take_pending(&mut self, id: &Id) -> bool {
        let taken = self.pending.remove(id);
        if let Some(pending) = &taken {
            self.change_count(&pending.consumer, -1);
        }
        taken.is_some()
    }

    fn change_count(&mut self, name: &[u8], change: isize) {
        if let Some(consumer) = self.consumers.get_mut(name) {
            consumer.pending = consumer.pending.wrapping_add_signed(change);
        }
    }

    fn deliver(
        &mut self,
        stream: &Stream,
        count: usize,
        consumer: Option<&Arc<[u8]>>,
        texts: &mut Vec<u8>,
    ) -> Option<usize> {
        let entries = stream.range(self.last.next()?, Id::LAST, count);
        let first = stream.first_entry().map(|first| first.id);
        let time = now();
        for entry in &entries {
            let can_count = self.last > stream.deleted && Some(self.last) >= first;
            self.read = match self.read {
                Some(read) if can_count => Some(read.saturating_add(1)),
                _ => stream.position(entry.id),
            };
            self.last = entry.id;
            if let Some(consumer) = consumer {
                let pending = Pending {
                    consumer: consumer.clone(),
                    time,
                    count: 1,
                };
                self.put_pending(entry.id, pending);
            }
            entry.write(texts)?;
        }
        Some(entries.len())
    }

    fn repeat(
        &mut self,
        stream: &Stream,
        after: Id,
        count: usize,
        consumer: &Arc<[u8]>,
        protocol: i64,
        texts: &mut Vec<u8>,
    ) -> Option<usize> {
        let mut found = 0;
        let pending = self.pending.range_mut((Excluded(after), Unbounded));
        let own = pending.filter(|(_, pending)| pending.consumer == *consumer);
        for (id, pending) in own.take(count) {
            found += 1;
            if let Some(entry) = stream.find(*id) {
                pending.time = now();
                pending.count += 1;
                entry.write(texts)?;
            } else {
                texts.extend(b"*2\r\n");
                bulk(&id.text(), texts)?;
                texts.extend(nothing(protocol).as_bytes());
            }
        }
        Some(found)
    }

    fn claim(
        &mut self,
        stream: &Stream,
        id: Id,
        consumer: &Arc<[u8]>,
        claim: &Claim,
    ) -> Option<bool> {
        let exists = stream.find(id).is_some();
        let count = match self.pending.get(&id) {
            Some(_) if !exists => {
                self.take_pending(&id);
                return Some(false);
            }
            Some(pending) if now().saturating_sub(pending.time) >= claim.least_idle => {
                pending.count
            }
            None if exists && claim.creates => 1,
            _ => return None,
        };
        let count = claim.count.unwrap_or(count + u64::from(!claim.only_ids));
        let pending = Pending {
            consumer: consumer.clone(),
            time: claim.time,
            count,
        };
        self.put_pending(id, pending);
        self.note_active(consumer);
        Some(true)
    }
}

impl Table {
    pub fn has_news_for_group(&self, key: &[u8], request: &[Key]) -> bool {
        let stream = self.stream(key).ok().flatten();
        let names = read_streams(b"XREADGROUP", request)
            .ok()
            .and_then(|read| read.group);
        let group = stream.zip(names);
        let group = group.and_then(|(stream, [name, _])| stream.groups.get(name));
        stream.zip(group).is_none_or(|(stream, group)| {
            let last = stream.last_entry();
            last.is_some_and(|entry| entry.id > group.last)
        })
    }
}

fn write_optional(number: Option<i64>, bytes: &mut Vec<u8>) {
    values::write_number(number.map_or(0, |number| number as u64 + 1), bytes);
}

fn read_optional(rest: &mut &[u8]) -> Option<Option<i64>> {
    let number = values::read_number(rest)?.checked_sub(1);
    number.map(i64::try_from).transpose().ok()
}

fn no_group(key: &[u8], name: &[u8], end: &str) -> Vec<u8> {
    let (key, name) = (shorten(key, ERROR_LIMIT), shorten(name, ERROR_LIMIT));
    let middle = b"' or consumer group '";
    let start = b"-NOGROUP No such key '";
    [start, &*key, middle, &*name, b"'", end.as_bytes(), b"\r\n"].concat()
}

fn no_group_for_key(key: &[u8], name: &[u8]) -> Vec<u8> {
    let (key, name) = (shorten(key, ERROR_LIMIT), shorten(name, ERROR_LIMIT));
    let start = b"-NOGROUP No such consumer group '";
    [start, &*name, b"' for key name '", &*key, b"'\r\n"].concat()
}

fn change_readers<T>(
    key: &[u8],
    name: &[u8],
    held: &mut Locks,
    work: impl FnOnce(&mut Readers, &mut Stream) -> Outcome<(T, usize)>,
) -> Outcome<Option<Option<T>>> {
    let changed = change(key, false, held, |stream| {
        let Some((name, mut group)) = stream.groups.remove_entry(name) else {
            return Ok((None, 0));
        };
        let done = work(&mut group, stream);
        stream.groups.insert(name, group);
        let (result, changes) = done?;
        Ok((Some(result), changes))
    })?;
    Ok(changed.map(Option::flatten))
}

pub fn add_part([key, name, part]: [&Key; 3], taken: &[Key], held: &mut Locks) -> Option<()> {
    let part = Readers::load(&mut &part[..])?;
    let taken = read_ids(taken).ok()?;
    let add = |group: &mut Readers, _: &mut Stream| Ok((group.add_part(part, &taken), 1));
    change_readers(key, name, held, add).ok()?.map(drop)
}

fn look_at_group<T>(
    key: &[u8],
    name: &[u8],
    held: &mut Locks,
    work: impl FnOnce(&Readers) -> Option<T>,
) -> Answer<Option<T>> {
    let found = look(key, held, |stream| {
        let group = stream.and_then(|stream| stream.groups.get(name));
        Ok(Some(group.map(work)))
    })?;
    let result = found.map(|found| found.ok_or_else(|| no_group(key, name, "")));
    Ok(result.transpose()?.flatten())
}

fn need_stream(key: &[u8], error: &'static str, held: &mut Locks) -> Outcome<Option<()>> {
    look(key, held, |stream| stream.map(|_| Some(())).ok_or(error))
}

fn write_number(number: i64, replies: &mut Vec<u8>) -> Option<()> {
    write!(replies, ":{number}\r\n").ok()
}

fn write_length(length: usize, replies: &mut Vec<u8>) -> Option<()> {
    write!(replies, "*{length}\r\n").ok()
}

fn write_fields(count: usize, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let (kind, parts) = if protocol == 3 { ('%', 1) } else { ('*', 2) };
    write!(replies, "{kind}{}\r\n", count * parts).ok()
}

fn write_field(name: &str, number: i64, replies: &mut Vec<u8>) -> Option<()> {
    bulk(name.as_bytes(), replies)?;
    write_number(number, replies)
}

fn write_progress(
    stream: &Stream,
    group: &Readers,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    bulk(b"last-delivered-id", replies)?;
    bulk(&group.last.text(), replies)?;
    for (name, number) in [("entries-read", group.read), ("lag", stream.lag(group))] {
        bulk(name.as_bytes(), replies)?;
        match number {
            Some(number) => write_number(number, replies)?,
            None => missing(protocol, replies),
        }
    }
    Some(())
}

fn write_groups(stream: &Stream, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    write_length(stream.groups.len(), replies)?;
    for (name, group) in &stream.groups {
        write_fields(6, protocol, replies)?;
        bulk(b"name", replies)?;
        bulk(name, replies)?;
        write_field("consumers", group.consumers.len() as i64, replies)?;
        write_field("pending", group.pending.len() as i64, replies)?;
        write_progress(stream, group, protocol, replies)?;
    }
    Some(())
}

fn write_consumers(group: &Readers, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let now = now();
    write_length(group.consumers.len(), replies)?;
    for (name, consumer) in &group.consumers {
        let inactive = consumer.active.map_or(-1, |active| (now - active).max(0));
        write_fields(4, protocol, replies)?;
        bulk(b"name", replies)?;
        bulk(name, replies)?;
        write_field("pending", consumer.pending as i64, replies)?;
        write_field("idle", (now - consumer.seen).max(0), replies)?;
        write_field("inactive", inactive, replies)?;
    }
    Some(())
}

pub fn write_all(
    stream: &Stream,
    count: usize,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    write_length(stream.groups.len(), replies)?;
    for (name, group) in &stream.groups {
        write_fields(7, protocol, replies)?;
        bulk(b"name", replies)?;
        bulk(name, replies)?;
        write_progress(stream, group, protocol, replies)?;
        write_field("pel-count", group.pending.len() as i64, replies)?;
        bulk(b"pending", replies)?;
        write_length(group.pending.len().min(count), replies)?;
        for (id, pending) in group.pending.iter().take(count) {
            replies.extend(b"*4\r\n");
            bulk(&id.text(), replies)?;
            bulk(&pending.consumer, replies)?;
            write_number(pending.time, replies)?;
            write_number(pending.count as i64, replies)?;
        }
        bulk(b"consumers", replies)?;
        write_length(group.consumers.len(), replies)?;
        for (name, consumer) in &group.consumers {
            let shown = consumer.pending.min(count);
            write_fields(5, protocol, replies)?;
            bulk(b"name", replies)?;
            bulk(name, replies)?;
            write_field("seen-time", consumer.seen, replies)?;
            write_field("active-time", consumer.active.unwrap_or(-1), replies)?;
            write_field("pel-count", consumer.pending as i64, replies)?;
            bulk(b"pending", replies)?;
            write_length(shown, replies)?;
            for (id, pending) in group.pending_of(name).take(shown) {
                replies.extend(b"*3\r\n");
                bulk(&id.text(), replies)?;
                write_number(pending.time, replies)?;
                write_number(pending.count as i64, replies)?;
            }
        }
    }
    Some(())
}

fn read_group_options(
    subcommand: &[u8],
    options: &[Key],
    creates: &mut bool,
) -> Answer<Option<i64>> {
    let can_create = subcommand.eq_ignore_ascii_case(b"CREATE");
    let mut read = None;
    let mut rest = options;
    while let [word, after @ ..] = rest {
        rest = match (&*word.to_ascii_uppercase(), after) {
            (b"MKSTREAM", _) if can_create => {
                *creates = true;
                after
            }
            (b"ENTRIESREAD", [number, after @ ..]) => {
                let number = read_number(number)?;
                if number < -1 {
                    return Err(NEGATIVE_READ.into());
                }
                read = Some(number).filter(|number| *number >= 0);
                after
            }
            _ => {
                let start = b"-ERR unknown subcommand or wrong number of arguments for '";
                return Err([start, subcommand, b"'. Try XGROUP HELP.\r\n"].concat());
            }
        };
    }
    Ok(read)
}

fn change_groups(
    subcommand: &[u8],
    [key, name]: [&Key; 2],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    let action = &*subcommand.to_ascii_uppercase();
    if let b"CREATE" | b"SETID" = action {
        let mut creates = false;
        let read = read_group_options(subcommand, &words[1..], &mut creates)?;
        let id = match (action, &*words[0]) {
            (_, b"$") => Ok(None),
            (b"SETID", end @ (b"-" | b"+")) => read_end(end).map(Some),
            (_, id) => read_id(id, 0).map(Some),
        };
        if creates {
            look(key, held, |_| Ok(Some(())))?;
            id?;
        }
        let changed = change(key, creates, held, |stream| {
            let is_new = action == b"CREATE";
            if !is_new && !stream.groups.contains_key(name) {
                return Ok((None, 0));
            }
            let last = id?.unwrap_or(stream.last);
            if is_new && stream.groups.contains_key(name) {
                return Err(GROUP_EXISTS);
            }
            if is_new {
                stream.groups.insert(name.clone(), Readers::default());
            }
            let group = stream.groups.get_mut(name);
            let group = group.map(|group| (group.last, group.read) = (last, read));
            Ok((group, 1))
        })?;
        let found = changed.map(|found| found.ok_or(NO_STREAM)).transpose()?;
        let group = found.map(|group| group.ok_or_else(|| no_group_for_key(key, name)));
        let done = group.transpose()?;
        replies.extend(b"+OK\r\n");
        return Ok(done);
    }
    need_stream(key, NO_STREAM, held)?;
    let number = if action == b"DESTROY" {
        let removed = change(key, false, held, |stream| {
            let removed = usize::from(stream.groups.remove(name).is_some());
            Ok((Some(removed), removed))
        })?;
        let removed = removed.map(Option::flatten);
        if removed == Some(Some(1)) {
            note_news(key, held);
        }
        removed
    } else {
        change_readers(key, name, held, |group, _| {
            if action == b"CREATECONSUMER" {
                let added = usize::from(group.add_consumer(&words[0]));
                return Ok((added, added));
            }
            let removed = group.remove_consumer(&words[0]);
            Ok((removed.unwrap_or(0), usize::from(removed.is_some())))
        })?
    };
    let number = number.map(|number| number.ok_or_else(|| no_group_for_key(key, name)));
    let number = number.transpose()?;
    Ok(number.and_then(|number| write_number(number as i64, replies)))
}

fn read(
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    let read = read_streams(b"XREADGROUP", request)?;
    let [name, consumer] = read.group.ok_or(NO_GROUP_OPTION)?;
    let mut starts = Vec::new();
    for (key, id) in read.keys.iter().zip(read.ids) {
        let exists = look(key, held, |stream| {
            Ok(Some(
                stream.is_some_and(|stream| stream.groups.contains_key(name)),
            ))
        })?;
        if exists == Some(false) {
            return Err(no_group(key, name, IN_READ));
        }
        if let sign @ (b"$" | b"+") = &**id {
            let sign = char::from(sign[0]);
            let error = format!(
                "-ERR The {sign} ID is meaningless in the context of XREADGROUP: you want to \
                 read the history of this consumer by specifying a proper ID, or use the > ID \
                 to get new messages. The {sign} ID would just return an empty result set.\r\n"
            );
            return Err(error.into());
        }
        let is_new = **id == *b">";
        starts.push(if is_new { None } else { Some(read_id(id, 0)?) });
    }
    let mut found = 0;
    let mut done = Some(());
    let mut shown = Vec::new();
    for (key, start) in read.keys.iter().zip(starts) {
        let written = change_readers(key, name, held, |group, stream| {
            let (consumer, is_new) = group.see(consumer);
            let mut texts = Vec::new();
            let count = match start {
                Some(after) => {
                    group.repeat(stream, after, read.count, &consumer, protocol, &mut texts)
                }
                None => {
                    let owner = read.acknowledges.then_some(&consumer);
                    group.deliver(stream, read.count, owner, &mut texts)
                }
            };
            let count = count.unwrap_or(0);
            if count > 0 && start.is_none() && read.acknowledges {
                group.note_active(&consumer);
            }
            if count > 0 || start.is_some() {
                found += 1;
                write_name(key, protocol, &mut shown);
                write_length(count, &mut shown);
                shown.extend(texts);
            }
            Ok(((), usize::from(is_new) + usize::from(count > 0)))
        })?;
        done = done.and(written.map(drop));
    }
    Ok(done.and_then(|()| write_found(found, &shown, protocol, replies)))
}

pub fn read_new(
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let done = read(request, protocol, held, replies);
    reply_error(done, replies)
}

pub fn meet(request: &[Key], held: &mut Locks) {
    let read = read_streams(b"XREADGROUP", request).ok();
    let named = read.and_then(|read| Some((read.keys, read.group?)));
    if let Some((keys, [name, consumer])) = named {
        for key in keys {
            let _ = change_readers(key, name, held, |group, _| {
                Ok(((), usize::from(group.see(consumer).1)))
            });
        }
    }
}

fn acknowledge(
    key: &[u8],
    name: &[u8],
    ids: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    let removed = change_readers(key, name, held, |group, _| {
        let ids = read_ids(ids)?;
        let removed = ids.iter().filter(|id| group.take_pending(id));
        let count = removed.count();
        Ok((count, count))
    })?;
    Ok(removed.and_then(|count| write_number(count.unwrap_or(0) as i64, replies)))
}

fn read_ids(ids: &[Key]) -> Outcome<Vec<Id>> {
    ids.iter().map(|id| read_id(id, 0)).collect()
}

fn read_deleted(words: &[Key]) -> Outcome<(References, &[Key])> {
    let (references, rest) = match &*words[0].to_ascii_uppercase() {
        b"KEEPREF" => (References::Keep, &words[1..]),
        b"DELREF" => (References::Delete, &words[1..]),
        b"ACKED" => (References::Acknowledged, &words[1..]),
        _ => (References::Keep, words),
    };
    let (count, ids) = match rest {
        [word, count, ids @ ..] if word.eq_ignore_ascii_case(b"IDS") => (count, ids),
        _ => return Err(SYNTAX_ERROR),
    };
    let count = parse_number(count, 1..=i64::MAX).ok_or(BAD_ID_COUNT)?;
    if count as usize != ids.len() {
        return Err(SYNTAX_ERROR);
    }
    Ok((references, ids))
}

pub struct Removed {
    found: Vec<Id>,
    pending: Vec<(Key, Vec<Id>)>,
}

impl Removed {
    pub fn read(stream: &Stream, name: &[u8], request: &[Key]) -> Option<Removed> {
        let first = match name {
            b"XACKDEL" => 3,
            b"XDELEX" => 2,
            _ => return None,
        };
        let mut ids = Vec::new();
        for id in read_ids(read_deleted(request.get(first..)?).ok()?.1).ok()? {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let pending = stream.groups.iter().map(|(name, group)| {
            let own = ids.iter().copied().filter(|id| group.is_pending(id));
            (name.clone(), own.collect())
        });
        let pending = pending.collect();
        ids.retain(|id| stream.find(*id).is_some());
        Some(Removed {
            found: ids,
            pending,
        })
    }

    pub fn list(&self, stream: &Stream) -> Vec<(Option<&Key>, Vec<Id>)> {
        let taken = self.pending.iter().map(|(name, ids)| {
            let group = stream.groups.get(name);
            let is_taken = |id: &Id| group.is_none_or(|group| !group.is_pending(id));
            let taken = ids.iter().copied().filter(is_taken);
            (Some(name), taken.collect::<Vec<_>>())
        });
        let gone = self.found.iter().copied();
        let gone = gone.filter(|id| stream.find(*id).is_none()).collect();
        let parts = taken.chain([(None, gone)]);
        parts.filter(|(_, ids)| !ids.is_empty()).collect()
    }
}

fn delete(
    key: &[u8],
    name: Option<&Key>,
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    look(key, held, |_| Ok(Some(())))?;
    let (references, ids) = read_deleted(words)?;
    let changed = match name {
        Some(name) => change_readers(key, name, held, |group, stream| {
            let results = read_ids(ids)?;
            let before = stream.count_parts();
            let results = results.iter().map(|id| match group.take_pending(id) {
                true => stream.delete(*id, &references).max(1),
                false => -1,
            });
            let results: Vec<_> = results.collect();
            let acknowledged = results.iter().filter(|result| **result > 0).count();
            Ok((results, acknowledged + before - stream.count_parts()))
        })?,
        None => change(key, false, held, |stream| {
            let results = read_ids(ids)?;
            let before = stream.count_parts();
            let results = results.iter().map(|id| stream.delete(*id, &references));
            let results: Vec<_> = results.collect();
            Ok((results, before - stream.count_parts()))
        })?,
    };
    Ok(changed.and_then(|results| {
        let results = results.unwrap_or_else(|| vec![-1; ids.len()]);
        write_length(results.len(), replies)?;
        let mut results = results.into_iter();
        results.try_for_each(|result| write_number(result, replies))
    }))
}

fn write_summary(group: &Readers, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    replies.extend(b"*4\r\n");
    write_number(group.pending.len() as i64, replies)?;
    let ends = group.pending.keys().next().zip(group.pending.keys().last());
    let Some((first, last)) = ends else {
        missing(protocol, replies);
        missing(protocol, replies);
        replies.extend(nothing(protocol).as_bytes());
        return Some(());
    };
    bulk(&first.text(), replies)?;
    bulk(&last.text(), replies)?;
    let owners = group.consumers.iter();
    let owners = owners.filter(|(_, consumer)| consumer.pending > 0);
    write_length(owners.clone().count(), replies)?;
    for (name, consumer) in owners {
        replies.extend(b"*2\r\n");
        bulk(name, replies)?;
        bulk(consumer.pending.to_string().as_bytes(), replies)?;
    }
    Some(())
}

fn show_pending(
    key: &[u8],
    name: &[u8],
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    if words.is_empty() {
        return look_at_group(key, name, held, |group| {
            write_summary(group, protocol, replies)
        });
    }
    if !(3..=6).contains(&words.len()) {
        return Err(SYNTAX_ERROR.into());
    }
    let (least_idle, rest) = match words {
        [word, idle, rest @ ..] if word.eq_ignore_ascii_case(b"IDLE") => (read_number(idle)?, rest),
        _ => (0, words),
    };
    let [start, end, count, consumer @ ..] = rest else {
        return Err(SYNTAX_ERROR.into());
    };
    let count = read_number(count)?.max(0) as usize;
    let (start, end) = (read_start(start)?, read_end(end)?);
    let consumer = consumer.first();
    look_at_group(key, name, held, |group| {
        let now = now();
        let pending = group.pending.range(start..);
        let pending = pending.take_while(|(id, _)| **id <= end);
        let pending = pending.map(|(id, pending)| (id, pending, (now - pending.time).max(0)));
        let pending = pending.filter(|(_, pending, idle)| {
            *idle >= least_idle && consumer.is_none_or(|name| **name == *pending.consumer)
        });
        let pending: Vec<_> = pending.take(count).collect();
        write_length(pending.len(), replies)?;
        for (id, pending, idle) in pending {
            replies.extend(b"*4\r\n");
            bulk(&id.text(), replies)?;
            bulk(&pending.consumer, replies)?;
            write_number(idle, replies)?;
            write_number(pending.count as i64, replies)?;
        }
        Some(())
    })
}

fn read_claim_number(text: &[u8], option: &str, command: &str) -> Answer<i64> {
    let number = read_number(text)
        .map_err(|_| format!("-ERR Invalid {option} argument for {command}\r\n").into_bytes())?;
    Ok(number.max(0))
}

fn write_claimed(ids: &[Id], stream: &Stream, only_ids: bool, replies: &mut Vec<u8>) -> Option<()> {
    write_length(ids.len(), replies)?;
    if only_ids {
        return ids.iter().try_for_each(|id| bulk(&id.text(), replies));
    }
    let mut entries = ids.iter().filter_map(|id| stream.find(*id));
    entries.try_for_each(|entry: Entry| entry.write(replies))
}

fn read_claim(least_idle: &[u8], words: &[Key]) -> Answer<(Claim, Vec<Id>, Id)> {
    let now = now();
    let mut claim = Claim {
        least_idle: read_claim_number(least_idle, "min-idle-time", "XCLAIM")?,
        time: now,
        count: None,
        creates: false,
        only_ids: false,
    };
    let ids = words.iter().map_while(|word| read_id(word, 0).ok());
    let ids: Vec<_> = ids.collect();
    let mut last = Id::default();
    let mut rest = &words[ids.len()..];
    while let [word, after @ ..] = rest {
        rest = match (&*word.to_ascii_uppercase(), after) {
            (b"FORCE", _) => {
                claim.creates = true;
                after
            }
            (b"JUSTID", _) => {
                claim.only_ids = true;
                after
            }
            (b"LASTID", [id, after @ ..]) => {
                last = read_id(id, 0)?;
                after
            }
            (option @ (b"IDLE" | b"TIME" | b"RETRYCOUNT"), [number, after @ ..]) => {
                let shown = format!("{} option", String::from_utf8_lossy(option));
                let number = read_claim_number(number, &shown, "XCLAIM")?;
                match option {
                    b"IDLE" => claim.time = now.saturating_sub(number).max(0),
                    b"TIME" => claim.time = number.min(now),
                    _ => claim.count = Some(number as u64),
                }
                after
            }
            _ => {
                let word = shorten(word, usize::MAX);
                return Err([b"-ERR Unrecognized XCLAIM option '", &*word, b"'\r\n"].concat());
            }
        };
    }
    Ok((claim, ids, last))
}

fn claim(
    [key, name, consumer, least_idle]: [&Key; 4],
    words: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    let read = read_claim(least_idle, words);
    let claimed = change_readers(key, name, held, |group, stream| {
        let Ok((claim, ids, last)) = &read else {
            return Ok((None, 0));
        };
        let (consumer, is_new) = group.see(consumer);
        let is_moved = *last > group.last;
        group.last = group.last.max(*last);
        let mut claimed = ids.clone();
        let mut taken = 0;
        claimed.retain(|id| {
            let result = group.claim(stream, *id, &consumer, claim);
            taken += usize::from(result.is_some());
            result == Some(true)
        });
        let changes = usize::from(is_new) + taken.max(usize::from(is_moved));
        let written = write_claimed(&claimed, stream, claim.only_ids, replies);
        Ok((written, changes))
    })?;
    let claimed = claimed.map(|found| found.ok_or_else(|| no_group(key, name, "")));
    let claimed = claimed.transpose()?.flatten();
    read.map(|_| claimed)
}

fn claim_next(
    [key, name, consumer, least_idle, start]: [&Key; 5],
    options: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    let mut claim = Claim {
        least_idle: read_claim_number(least_idle, "min-idle-time", "XAUTOCLAIM")?,
        time: now(),
        count: None,
        creates: false,
        only_ids: false,
    };
    let start = read_start(start)?;
    let mut count = CLAIM_COUNT;
    let mut rest = options;
    while let [word, after @ ..] = rest {
        rest = match (&*word.to_ascii_uppercase(), after) {
            (b"JUSTID", _) => {
                claim.only_ids = true;
                after
            }
            (b"COUNT", [number, after @ ..]) => {
                let number = parse_number(number, 1..=LARGEST_COUNT);
                count = number.ok_or(COUNT_TOO_SMALL)? as usize;
                after
            }
            _ => return Err(SYNTAX_ERROR.into()),
        };
    }
    let claimed = change_readers(key, name, held, |group, stream| {
        let (consumer, is_new) = group.see(consumer);
        let tries = count.saturating_mul(TRIES_FOR_EACH);
        let ids = group.pending.range(start..).map(|(id, _)| *id);
        let ids: Vec<_> = ids.take(tries.saturating_add(1)).collect();
        let (mut claimed, mut deleted) = (Vec::new(), Vec::new());
        let mut next = Id::default();
        for (tried, id) in ids.into_iter().enumerate() {
            if tried == tries || claimed.len() + deleted.len() == count {
                next = id;
                break;
            }
            match group.claim(stream, id, &consumer, &claim) {
                Some(true) => claimed.push(id),
                Some(false) => deleted.push(id),
                None => {}
            }
        }
        replies.extend(b"*3\r\n");
        let written = bulk(&next.text(), replies)
            .and_then(|()| write_claimed(&claimed, stream, claim.only_ids, replies))
            .and_then(|()| write_claimed(&deleted, stream, true, replies));
        let changes = usize::from(is_new) + claimed.len() + deleted.len();
        Ok((written, changes))
    })?;
    let claimed = claimed.map(|found| found.ok_or_else(|| no_group(key, name, "")));
    Ok(claimed.transpose()?.flatten())
}

fn describe(
    key: &[u8],
    name: Option<&Key>,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Answer<Option<()>> {
    let done = look(key, held, |stream| {
        let stream = stream.ok_or(NO_KEY)?;
        let Some(name) = name else {
            return Ok(Some(write_groups(stream, protocol, replies)));
        };
        let group = stream.groups.get(name);
        Ok(group.map(|group| write_consumers(group, protocol, replies)))
    })?;
    let error = || no_group_for_key(key, name.map_or(b"", |name| name));
    done.ok_or_else(error)
}

fn reply_error(done: Answer<Option<()>>, replies: &mut Vec<u8>) -> Option<()> {
    done.unwrap_or_else(|error| {
        replies.extend(error);
        Some(())
    })
}

pub fn run(
    name: &[u8],
    request: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if name == b"XGROUP"
        && let Err(error) = server::check(name, request)
    {
        replies.extend(error);
        return Some(());
    }
    let done = match (name, request) {
        _ if find_valid_keys(name, request).is_none() => {
            wrong_number(name, replies);
            return Some(());
        }
        (b"XGROUP" | b"XINFO", [_, _]) => {
            let help = if name == b"XGROUP" {
                GROUP_HELP
            } else {
                INFO_HELP
            };
            replies.extend(help.as_bytes());
            return Some(());
        }
        (b"XACK", [_, key, group, ids @ ..]) => acknowledge(key, group, ids, held, replies),
        (b"XACKDEL", [_, key, group, words @ ..]) => delete(key, Some(group), words, held, replies),
        (b"XDELEX", [_, key, words @ ..]) => delete(key, None, words, held, replies),
        (b"XPENDING", [_, key, group, words @ ..]) => {
            show_pending(key, group, words, protocol, held, replies)
        }
        (b"XCLAIM", [_, key, group, consumer, idle, words @ ..]) => {
            claim([key, group, consumer, idle], words, held, replies)
        }
        (b"XAUTOCLAIM", [_, key, group, consumer, idle, start, options @ ..]) => {
            claim_next([key, group, consumer, idle, start], options, held, replies)
        }
        (b"XGROUP", [_, subcommand, key, group, words @ ..]) => {
            change_groups(subcommand, [key, group], words, held, replies)
        }
        _ => describe(&request[2], request.get(3), protocol, held, replies),
    };
    reply_error(done, replies)
}
