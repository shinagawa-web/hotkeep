use std::collections::BTreeMap;

use crate::hyperloglog::{for_valkey, is_own};
use crate::parts::{PART_OF_GROUP, lock};
use crate::replicas::{Changes, end};
use crate::stream::{Id, Stream};
use crate::stream_groups::Readers;
use crate::valkey_writer::write_dump;
use crate::{
    Group, Item, Key, Locks, SHARDS, View, backlog, commands, find_shard, hash_key, read_buffered,
};

const UNKNOWN: [&[u8]; 6] = [
    PART_OF_GROUP,
    b"PFADD",
    b"PFCOUNT",
    b"XAUTOCLAIM",
    b"XCLAIM",
    b"XREADGROUP",
];

const DELETING: [&[u8]; 3] = [b"DEL", b"DELIFEQ", b"GETDEL"];

pub struct Deleted(Vec<(usize, Key)>);

impl Deleted {
    pub fn read(name: &[u8], request: &[Key], held: &mut Locks) -> Option<Deleted> {
        if !backlog::is_on() || !DELETING.contains(&name) {
            return None;
        }
        let first = held.database * SHARDS;
        let place = |key: &Key| (first + find_shard(hash_key(key)), key.clone());
        let keys = commands::find_valid_keys(name, request)?;
        let mut keys: Vec<_> = keys.map(place).collect();
        lock(keys.iter().map(|(number, _)| *number), held)?;
        keys.retain(|(number, key)| {
            let table = held.tables.get(*number);
            table.is_some_and(|table| table.look_at(key).is_some())
        });
        held.is_noted_later = true;
        Some(Deleted(keys))
    }

    pub fn note(self, held: &mut Locks) -> Option<()> {
        held.is_noted_later = false;
        for (number, key) in self.0 {
            let place = held.tables.find(number).ok()?;
            let table = held.tables.at(place);
            if table.dirty.contains(&key) {
                table.deleted.insert(key);
            }
        }
        Some(())
    }
}

#[inline(never)]
pub fn add_written(changes: &mut Changes, name: &[u8], item: &Item, request: Vec<u8>) {
    if UNKNOWN.contains(&name) || is_hyperloglog(item) {
        let for_valkey = change(item, &request);
        changes.add_both(for_valkey, |changes| changes.add_written(request));
    } else {
        changes.add_written(request);
    }
}

pub fn add_new(changes: &mut Changes, name: &[u8], item: &Item, request: Vec<u8>) {
    let for_valkey = if UNKNOWN.contains(&name) || is_hyperloglog(item) {
        put(item)
    } else {
        take(request)
    };
    changes.add_both(for_valkey, |changes| changes.put(item));
}

pub fn add_emptying(changes: &mut Changes, key: &[u8], request: Vec<u8>) {
    changes.add_both(take(request), |changes| changes.add(&[b"DEL", key]));
}

fn take(request: Vec<u8>) -> Changes {
    let mut changes = Changes::default();
    changes.add_written(request);
    changes
}

pub fn has_paths(item: &Item) -> bool {
    matches!(item.value(), View::Group(Group::Paths(_)))
}

pub fn is_hyperloglog(item: &Item) -> bool {
    matches!(item.value(), View::Text(text) if is_own(text))
}

pub fn has_own_form(item: &Item) -> bool {
    matches!(item.value(), View::Group(_)) || is_hyperloglog(item)
}

pub fn put(item: &Item) -> Changes {
    let mut changes = Changes::default();
    let (key, mut bytes) = (item.key(), Vec::new());
    if let View::Text(text) = item.value() {
        let converted = for_valkey(text);
        changes.put_text(item, converted.as_deref().unwrap_or(text));
    } else if write_dump(item.value(), &mut bytes).is_ok() {
        let expiry = end(item).to_string();
        let words = [b"RESTORE", key, expiry.as_bytes(), &bytes];
        changes.add(&[&words[..], &[b"REPLACE", b"ABSTTL"]].concat());
    } else {
        changes.add(&[b"DEL", key]);
    }
    changes
}

fn change(item: &Item, request: &[u8]) -> Changes {
    let part = match item.value() {
        View::Group(Group::Stream(stream)) => change_group(stream, request),
        _ => None,
    };
    part.unwrap_or_else(|| put(item))
}

fn change_group(stream: &Stream, request: &[u8]) -> Option<Changes> {
    let mut words = Vec::new();
    read_buffered(request, &mut words)?;
    let ([_, key, name, part], taken) = words.split_first_chunk()?;
    let part = Readers::load(&mut &part[..])?;
    let mut changes = Changes::default();
    if !taken.is_empty() {
        let start = [&b"XACK"[..], key, name];
        let taken: Vec<_> = taken.iter().map(|id| &**id).collect();
        changes.add(&[&start, &*taken].concat());
    }
    let consumer = part.consumers.keys().next()?;
    changes.add(&[b"XGROUP", b"CREATECONSUMER", key, name, consumer]);
    claim(stream, &part, [key, name, consumer], &mut changes);
    let (last, read) = (part.last().text(), part.read.unwrap_or(-1).to_string());
    let words = [&b"XGROUP"[..], b"SETID", key, name, &last];
    changes.add(&[&words[..], &[b"ENTRIESREAD", read.as_bytes()]].concat());
    Some(changes)
}

fn claim(stream: &Stream, part: &Readers, names: [&[u8]; 3], changes: &mut Changes) {
    let mut same: BTreeMap<(i64, u64), Vec<Id>> = BTreeMap::new();
    let pending = part.pending.iter();
    for (id, pending) in pending.filter(|(id, _)| stream.find(**id).is_some()) {
        let ids = same.entry((pending.time, pending.count)).or_default();
        ids.push(*id);
    }
    for ((time, count), ids) in same {
        let ids: Vec<_> = ids.iter().map(|id| id.text()).collect();
        let ids: Vec<_> = ids.iter().map(|id| &**id).collect();
        let (time, count) = (time.to_string(), count.to_string());
        let options = [
            &b"TIME"[..],
            time.as_bytes(),
            b"RETRYCOUNT",
            count.as_bytes(),
        ];
        let start = [&[&b"XCLAIM"[..]], &names[..], &[b"0"]].concat();
        changes.add(&[&start, &ids, &options[..], &[&b"FORCE"[..], b"JUSTID"]].concat());
    }
}
