use std::io::Write;

use crate::item::Item;
use crate::stream::Id;
use crate::values::write_bytes;
use crate::{
    Group, Key, Locks, NEVER, Outcome, SHARDS, Set, View, database_count, hash_key, keys,
    lock_shard, scripts,
};

#[derive(Default)]
struct Digest([u32; 5]);

impl Digest {
    fn add(&mut self, parts: &[&[u8]]) {
        let mut bytes = Vec::new();
        parts.iter().for_each(|part| write_bytes(part, &mut bytes));
        let added = scripts::add_up(&bytes);
        let numbers = self.0.iter_mut().zip(added);
        numbers.for_each(|(number, added)| *number ^= added);
    }

    fn add_value(&mut self, value: View) {
        match value {
            View::Text(text) => self.add(&[text]),
            View::Group(group) => self.add_group(group),
        }
    }

    fn add_group(&mut self, group: &Group) {
        match group {
            Group::List(list) => {
                let values = (0_u64..).zip(list.values());
                values.for_each(|(place, value)| self.add(&[&place.to_le_bytes(), &value]));
            }
            Group::Set(Set::Small(packed)) => {
                packed.entries(0).for_each(|name| self.add(&[name]));
            }
            Group::Set(Set::Whole(whole)) => whole.all().for_each(|name| self.add(&[&name])),
            Group::Set(Set::Large(large)) => {
                let members = large.members.items.iter();
                members.for_each(|member| self.add(&[&member.name]));
            }
            Group::Hash(hash) => {
                hash.visit(NEVER, |field, value| {
                    self.add(&[field, value]);
                    Some(())
                });
            }
            Group::SortedSet(set) => {
                let members = set.members();
                members.for_each(|(name, score)| self.add(&[name, &(score + 0.0).to_le_bytes()]));
            }
            Group::Paths(paths) => {
                for (path, fields) in &paths.paths {
                    fields.visit(NEVER, |field, value| {
                        self.add(&[path, field, value]);
                        Some(())
                    });
                }
            }
            Group::Stream(stream) => {
                for entry in stream.range(Id::default(), Id::LAST, usize::MAX) {
                    let id = [entry.id.time, entry.id.sequence].map(u64::to_le_bytes);
                    let id = [id.as_flattened()].into_iter();
                    self.add(&id.chain(entry.pairs()).collect::<Vec<_>>());
                }
            }
        }
    }

    fn of(item: &Item) -> Digest {
        let (mut content, mut whole) = (Digest::default(), Digest::default());
        content.add_value(item.value());
        let content = content.0.map(u32::to_le_bytes);
        let ends = [u8::from(item.expiry() != NEVER)];
        let kind = item.value().kind().as_bytes();
        whole.add(&[kind, &ends, content.as_flattened()]);
        whole
    }

    fn write(self, replies: &mut Vec<u8>) -> Outcome<()> {
        write!(replies, "+{}\r\n", scripts::show_digits(self.0)).map_err(|_| "")
    }
}

pub fn show(keys: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Outcome<()> {
    write!(replies, "*{}\r\n", keys.len()).map_err(|_| "")?;
    for key in keys {
        let hash = hash_key(key);
        let table = lock_shard(hash, held).ok_or("")?;
        let position = table.find(hash, key);
        let digest = position.map(|position| Digest::of(&table.rows.items[position]));
        digest.unwrap_or_default().write(replies)?;
    }
    Ok(())
}

pub fn show_all(held: &mut Locks, replies: &mut Vec<u8>) -> Outcome<()> {
    keys::lock_everything(database_count(), held).ok_or("")?;
    let mut digest = Digest::default();
    for table in held.tables.values() {
        let database = (table.number / SHARDS).to_le_bytes();
        for item in &table.rows.items {
            let value = Digest::of(item).0.map(u32::to_le_bytes);
            digest.add(&[&database, item.key(), value.as_flattened()]);
        }
    }
    digest.write(replies)
}
