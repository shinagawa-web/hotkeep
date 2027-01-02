use crate::valkey_format::add_up_after;
use crate::whole::read_whole;
use crate::{Group, Hash, NEVER, Outcome, Set, View};

const PATHS_MISSING: &str = "-ERR Valkey has no hashes with paths\r\n";
const STREAMS_MISSING: &str = "-ERR streams cannot be written for Valkey yet\r\n";
const VERSION: u16 = 11;
const TEXT: u8 = 0;
const LIST: u8 = 1;
const SET: u8 = 2;
const HASH: u8 = 4;
const SORTED_SET: u8 = 5;
const EXPIRING_HASH: u8 = 22;
const WITHOUT_EXPIRY: i64 = -1;
const LONGEST_NUMBER: usize = 11;

pub fn write_dump(value: View, bytes: &mut Vec<u8>) -> Outcome<()> {
    let start = bytes.len();
    bytes.push(find_kind(value)?);
    write_content(value, bytes)?;
    bytes.extend(VERSION.to_le_bytes());
    let sum = add_up_after(0, &bytes[start..]);
    bytes.extend(sum.to_le_bytes());
    Ok(())
}

pub fn find_kind(value: View) -> Outcome<u8> {
    let View::Group(group) = value else {
        return Ok(TEXT);
    };
    match group {
        Group::List(_) => Ok(LIST),
        Group::Set(_) => Ok(SET),
        Group::Hash(_) if value.first_expiry() != NEVER => Ok(EXPIRING_HASH),
        Group::Hash(_) => Ok(HASH),
        Group::SortedSet(_) => Ok(SORTED_SET),
        Group::Paths(_) => Err(PATHS_MISSING),
        Group::Stream(_) => Err(STREAMS_MISSING),
    }
}

pub fn write_content(value: View, bytes: &mut Vec<u8>) -> Outcome<()> {
    let group = match value {
        View::Text(text) => {
            write_text(text, bytes);
            return Ok(());
        }
        View::Group(group) => group,
    };
    let kind = find_kind(value)?;
    write_length(group.len() as u64, bytes);
    match group {
        Group::List(list) => list.values().for_each(|value| write_text(&value, bytes)),
        Group::Set(set) => write_set(set, bytes),
        Group::Hash(hash) => write_hash(hash, kind == EXPIRING_HASH, bytes),
        Group::SortedSet(set) => {
            for (name, score) in set.in_order() {
                write_text(name, bytes);
                bytes.extend(score.to_le_bytes());
            }
        }
        Group::Paths(_) | Group::Stream(_) => {}
    }
    Ok(())
}

fn write_set(set: &Set, bytes: &mut Vec<u8>) {
    match set {
        Set::Small(packed) => packed.entries(0).for_each(|name| write_text(name, bytes)),
        Set::Whole(whole) => whole.all().for_each(|name| write_text(&name, bytes)),
        Set::Large(large) => {
            let members = large.members.items.iter();
            members.for_each(|member| write_text(&member.name, bytes));
        }
    }
}

fn write_hash(hash: &Hash, is_expiring: bool, bytes: &mut Vec<u8>) {
    let mut places = 0..;
    hash.visit(NEVER, |field, value| {
        write_text(field, bytes);
        write_text(value, bytes);
        if is_expiring {
            write_time(known(hash.expiry(places.next()?)), bytes);
        }
        Some(())
    });
}

fn known(expiry: i64) -> Option<i64> {
    (expiry != NEVER).then_some(expiry)
}

fn write_time(time: Option<i64>, bytes: &mut Vec<u8>) {
    bytes.extend(time.unwrap_or(WITHOUT_EXPIRY).to_le_bytes());
}

fn write_text(text: &[u8], bytes: &mut Vec<u8>) {
    if text.len() > LONGEST_NUMBER || !write_whole(text, bytes) {
        write_length(text.len() as u64, bytes);
        bytes.extend(text);
    }
}

fn write_whole(text: &[u8], bytes: &mut Vec<u8>) -> bool {
    let number = read_whole(text).and_then(|number| i32::try_from(number).ok());
    let Some(number) = number else {
        return false;
    };
    if let Ok(number) = i8::try_from(number) {
        bytes.extend([0xc0, number as u8]);
    } else if let Ok(number) = i16::try_from(number) {
        bytes.push(0xc1);
        bytes.extend(number.to_le_bytes());
    } else {
        bytes.push(0xc2);
        bytes.extend(number.to_le_bytes());
    }
    true
}

fn write_length(length: u64, bytes: &mut Vec<u8>) {
    if length < 0x40 {
        bytes.push(length as u8);
    } else if length < 0x4000 {
        bytes.extend((length as u16 | 0x4000).to_be_bytes());
    } else if let Ok(length) = u32::try_from(length) {
        bytes.push(0x80);
        bytes.extend(length.to_be_bytes());
    } else {
        bytes.push(0x81);
        bytes.extend(length.to_be_bytes());
    }
}
