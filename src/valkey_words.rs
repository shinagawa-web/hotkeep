use std::sync::atomic::Ordering::Relaxed;

use crate::hyperloglog::{for_valkey, is_own};
use crate::parts::{PART_OF_GROUP, lock, write};
use crate::replicas::{Changes, are_all_of_valkey, are_copied, end};
use crate::stream::Stream;
use crate::stream_groups::{Readers, Removed};
use crate::valkey_writer::write_dump;
use crate::{
    Group, Item, Key, Locks, SHARDS, View, backlog, commands, find_shard, hash_key, operating,
    read_buffered,
};

const UNKNOWN: [&[u8]; 6] = [
    PART_OF_GROUP,
    b"PFADD",
    b"PFCOUNT",
    b"XAUTOCLAIM",
    b"XCLAIM",
    b"XREADGROUP",
];

const CLAIMING: [&[u8]; 2] = [b"XAUTOCLAIM", b"XCLAIM"];

const DELETING: [&[u8]; 4] = [b"DEL", b"DELEX", b"DELIFEQ", b"GETDEL"];

fn is_deleting(name: &[u8]) -> bool {
    let is_lazy = operating::DELETES_LATER.load(Relaxed);
    DELETING.contains(&name) || (!is_lazy && [&b"RESTORE"[..], b"SPOP"].contains(&name))
}

fn is_of_several(name: &[u8], request: &[Key]) -> bool {
    request.len() > 2 && [&b"DEL"[..], b"UNLINK"].contains(&name) && are_all_of_valkey()
}

pub struct Deleted {
    keys: Vec<(usize, Key)>,
    written: Option<Vec<u8>>,
}

impl Deleted {
    pub fn read(name: &[u8], request: &[Key], held: &mut Locks) -> Option<Deleted> {
        let is_of_several = is_of_several(name, request);
        if !backlog::is_on() || !(is_of_several || is_deleting(name)) {
            return None;
        }
        let first = held.database * SHARDS;
        let place = |key: &Key| (first + find_shard(hash_key(key)), key.clone());
        let keys = commands::find_valid_keys(name, request)?;
        let mut keys: Vec<_> = keys.map(place).collect();
        lock(keys.iter().map(|(number, _)| *number), held)?;
        let is_whole = is_of_several && are_copied();
        (is_whole || is_deleting(name)).then_some(())?;
        keys.retain(|(number, key)| {
            let table = held.tables.get(*number);
            table.is_some_and(|table| table.look_at(key).is_some())
        });
        held.is_noted_later = true;
        let written = is_whole.then(|| write(name, request));
        Some(Deleted { keys, written })
    }

    pub fn note(self, held: &mut Locks) -> Option<()> {
        held.is_noted_later = false;
        let mut is_changed = false;
        for (number, key) in self.keys {
            let place = held.tables.find(number).ok()?;
            let table = held.tables.at(place);
            if self.written.is_some() {
                held.changes.collect_ended(table);
                is_changed |= table.dirty.remove(&key);
            } else if table.dirty.contains(&key) {
                table.deleted.insert(key);
            }
        }
        if let Some(written) = self.written.filter(|_| is_changed) {
            held.changes.select(held.database);
            held.changes.add_written(written);
        }
        Some(())
    }
}

pub fn hold_ended(name: &[u8], request: &[Key], held: &mut Locks) -> Option<()> {
    if held.is_noted_later || request.len() < 3 || !are_all_of_valkey() {
        return None;
    }
    let first = held.database * SHARDS;
    let keys: Vec<_> = commands::find_valid_keys(name, request)?.collect();
    let number = |key: &Key| first + find_shard(hash_key(key));
    lock(keys.iter().map(|key| number(key)), held)?;
    let is_ended = |key: &&&Key| {
        let table = held.tables.get(number(key));
        table.is_some_and(|table| table.find_expired(hash_key(key), key).is_some())
    };
    let count = keys.iter().filter(is_ended).count();
    held.is_noted_later = count > 1;
    held.is_noted_later.then_some(())
}

#[inline(never)]
pub fn add_written(
    changes: &mut Changes,
    name: &[u8],
    item: &Item,
    request: Vec<u8>,
    removed: Option<&Removed>,
) {
    if let (Some(removed), View::Group(Group::Stream(stream))) = (removed, item.value()) {
        let for_valkey = remove(item.key(), stream, removed);
        changes.add_both(for_valkey, |changes| changes.add_written(request));
    } else if UNKNOWN.contains(&name) || is_hyperloglog(item) {
        let for_valkey = change(item, name, &request);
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

fn remove(key: &[u8], stream: &Stream, removed: &Removed) -> Changes {
    let mut changes = Changes::default();
    for (group, ids) in removed.list(stream) {
        let name = [&b"XDEL"[..], b"XACK"][usize::from(group.is_some())];
        let ids: Vec<_> = ids.into_iter().map(|id| id.text()).collect();
        let start = [name, key].into_iter().chain(group.map(|group| &**group));
        let words: Vec<_> = start.chain(ids.iter().map(|id| &**id)).collect();
        changes.add(&words);
    }
    changes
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

fn change(item: &Item, name: &[u8], request: &[u8]) -> Changes {
    let part = match item.value() {
        View::Group(Group::Stream(stream)) => change_group(stream, name, request),
        _ => None,
    };
    part.unwrap_or_else(|| put(item))
}

fn change_group(stream: &Stream, command: &[u8], request: &[u8]) -> Option<Changes> {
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
    let is_claim = CLAIMING.contains(&command);
    if !claim(stream, &part, [key, name, consumer], is_claim, &mut changes) {
        changes.add(&[b"XGROUP", b"CREATECONSUMER", key, name, consumer]);
    } else if is_claim {
        return Some(changes);
    }
    let (last, read) = (part.last().text(), part.read.unwrap_or(-1).to_string());
    let words = [&b"XGROUP"[..], b"SETID", key, name, &last];
    changes.add(&[&words[..], &[b"ENTRIESREAD", read.as_bytes()]].concat());
    Some(changes)
}

fn claim(
    stream: &Stream,
    part: &Readers,
    names: [&[u8]; 3],
    is_claim: bool,
    changes: &mut Changes,
) -> bool {
    let pending = part.pending.iter();
    let kept = pending.filter(|(id, _)| stream.find(**id).is_some());
    let mut is_changed = false;
    for (id, pending) in kept {
        let last = [*id, part.last()][usize::from(is_claim)].text();
        let (time, count) = (pending.time.to_string(), pending.count.to_string());
        let id = id.text();
        let options = [
            &b"0"[..],
            &id,
            b"TIME",
            time.as_bytes(),
            b"RETRYCOUNT",
            count.as_bytes(),
        ];
        let end = [&b"FORCE"[..], b"JUSTID", b"LASTID", &last];
        changes.add(&[&[&b"XCLAIM"[..]], &names[..], &options, &end].concat());
        is_changed = true;
    }
    is_changed
}
