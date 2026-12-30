use std::io::Write;
use std::mem;

use crate::counts;
use crate::long_float::LongFloat;
use crate::sorted_set::NOT_A_FLOAT;
use crate::{
    Item, Key, LENGTH_LIMIT, Locks, NEVER, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, SetOptions,
    SetReply, Table, Value, WRONG_TYPE, add, bit_fields, bit_operations, bits, bulk, change_stored,
    find_range, from_start, get, get_and_remove, hash_key, hyperloglog, lock_shard, missing, now,
    parse_number, read_expiry, read_options, read_positions, set, set_all, strings_with_options,
    wrong_number,
};

pub const NOT_FINITE: &str = "-ERR increment would produce NaN or Infinity\r\n";
const BAD_OFFSET: &str = "-ERR offset is out of range\r\n";
const TOO_LONG: &str = "-ERR string exceeds maximum allowed size (proto-max-bulk-len)\r\n";

pub fn read_text(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&[u8], &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)).map(|item| &item.value) {
        Some(Value::Text(text)) => read(text, replies),
        Some(Value::Group(_)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            Some(())
        }
        None => read(b"", replies),
    }
}

pub fn length(key: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    read_text(key, held, replies, |text, replies| {
        replies.extend(format!(":{}\r\n", text.len()).into_bytes());
        Some(())
    })
}

pub fn part(
    key: &[u8],
    first: &[u8],
    last: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let Some((first, last)) = read_positions(first, last) else {
        replies.extend(NOT_A_NUMBER.as_bytes());
        return Some(());
    };
    read_text(key, held, replies, |text, replies| {
        if first < 0 && last < first {
            return bulk(b"", replies);
        }
        let last = from_start(last, text.len()).max(0);
        bulk(&text[find_range((first, last), text.len())], replies)
    })
}

pub fn append(key: &[u8], added: &[u8], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    write(key, None, added, held, replies)
}

pub fn write_at(
    key: &[u8],
    position: &[u8],
    added: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match parse_number(position, i64::MIN..=i64::MAX) {
        Some(0..) if added.is_empty() => length(key, held, replies)?,
        Some(position @ 0..) => write(key, Some(position as usize), added, held, replies)?,
        Some(_) => replies.extend(BAD_OFFSET.as_bytes()),
        None => replies.extend(NOT_A_NUMBER.as_bytes()),
    }
    Some(())
}

fn write(
    key: &[u8],
    position: Option<usize>,
    added: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let length = match shard.get(hash, key).map(|item| &item.value) {
        Some(Value::Text(text)) => text.len(),
        Some(Value::Group(_)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => 0,
    };
    let start = position.unwrap_or(length);
    let end = start.saturating_add(added.len());
    if end > LENGTH_LIMIT as usize {
        replies.extend(TOO_LONG.as_bytes());
        return Some(());
    }
    let replaced = change_text(&mut shard, hash, key, end, |text| {
        text[start..end].copy_from_slice(added);
    })?;
    shard.mark_changed(key);
    drop(shard);
    drop(replaced);
    replies.extend(format!(":{}\r\n", length.max(end)).into_bytes());
    Some(())
}

pub fn change_text(
    table: &mut Table,
    hash: u64,
    key: &[u8],
    least: usize,
    change: impl FnOnce(&mut [u8]),
) -> Option<Option<Item>> {
    let mut replaced = None;
    if table.get(hash, key).is_none() {
        replaced = table.insert(hash, key.into(), Value::Text(Key::default()), NEVER);
    }
    let found = table.find(hash, key)?;
    let item = &mut table.rows.items[found];
    let memory = item.memory();
    if let Value::Text(text) = &mut item.value {
        let mut bytes = mem::take(text).into_vec();
        let length = bytes.len().max(least);
        bytes.reserve_exact(length - bytes.len());
        bytes.resize(length, 0);
        change(&mut bytes);
        *text = bytes.into();
    }
    change_stored(memory, item.memory());
    Some(replaced)
}

pub fn add_float(
    key: &mut Key,
    step: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let (before, expiry) = match shard
        .get(hash, key)
        .map(|item| (&item.value, item.expiry()))
    {
        Some((Value::Text(text), expiry)) => (&**text, expiry),
        Some((Value::Group(_), _)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => (b"0".as_slice(), NEVER),
    };
    match sum(before, step) {
        Ok(sum) => {
            let text = sum.into_bytes();
            bulk(&text, replies)?;
            shard.insert(hash, mem::take(key), Value::Text(text.into()), expiry);
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn sum(before: &[u8], step: &[u8]) -> Outcome<String> {
    let read = |text| LongFloat::read(text).ok_or(NOT_A_FLOAT);
    read(before)?.show_sum(read(step)?)
}

pub fn get_and_expire(
    key: &[u8],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let expiry = match read_new_expiry(options) {
        Ok(expiry) => expiry,
        Err(error) => {
            replies.extend(error.into_bytes());
            return Some(());
        }
    };
    let hash = hash_key(key);
    let mut removed = None;
    let mut shard = lock_shard(hash, held)?;
    match counts::found(shard.get(hash, key)).map(|item| (&item.value, item.expiry())) {
        Some((Value::Text(text), before)) => {
            bulk(text, replies)?;
            if let Some(expiry) = expiry.filter(|expiry| before.max(*expiry) != NEVER) {
                (_, removed) = shard.expire_unless_past(hash, key, expiry, now());
            }
        }
        Some((Value::Group(_), _)) => replies.extend(WRONG_TYPE.as_bytes()),
        None => missing(protocol, replies),
    }
    drop(shard);
    drop(removed);
    Some(())
}

fn remove_if(
    key: &[u8],
    value: &[u8],
    is_equal: bool,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let removes = match shard.get(hash, key).map(|item| &item.value) {
        Some(Value::Text(text)) => (**text == *value) == is_equal,
        Some(Value::Group(_)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => false,
    };
    let removed = removes.then(|| shard.remove(hash, key));
    drop(shard);
    drop(removed);
    write!(replies, ":{}\r\n", i32::from(removes)).ok()
}

fn read_new_expiry(options: &[Key]) -> Result<Option<i64>, String> {
    let mut chosen = None;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        let option = option.to_ascii_uppercase();
        let time = match option.as_slice() {
            b"PERSIST" => None,
            b"EX" | b"PX" | b"EXAT" | b"PXAT" => Some(rest.next().ok_or(SYNTAX_ERROR)?),
            _ => return Err(SYNTAX_ERROR.into()),
        };
        let before = chosen.replace((option.clone(), time));
        if before.is_some_and(|(before, _)| before != option) {
            return Err(SYNTAX_ERROR.into());
        }
    }
    match chosen {
        Some((option, Some(time))) => read_end(&option, time, 1, "getex").map(Some),
        Some((_, None)) => Ok(Some(NEVER)),
        None => Ok(None),
    }
}

pub fn read_end(option: &[u8], time: &[u8], least: i64, command: &str) -> Result<i64, String> {
    let unit = if option.starts_with(b"EX") { 1000 } else { 1 };
    let start = if option.ends_with(b"AT") { 0 } else { now() };
    read_expiry(time, unit, start, least, command)
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"MGET", [_, _, ..]) => {
            replies.extend(format!("*{}\r\n", request.len() - 1).into_bytes());
            for key in &request[1..] {
                get(name, key, protocol, held, replies)?;
            }
        }
        (b"INCR", [_, key]) => add(key, 1, held, replies)?,
        (b"DECR", [_, key]) => add(key, -1, held, replies)?,
        (b"INCRBY" | b"DECRBY", [_, key, step]) => match parse_number(step, i64::MIN..=i64::MAX) {
            Some(step) if name == b"INCRBY" => add(key, step, held, replies)?,
            Some(i64::MIN) => replies.extend(b"-ERR decrement would overflow\r\n"),
            Some(step) => add(key, -step, held, replies)?,
            None => replies.extend(NOT_A_NUMBER.as_bytes()),
        },
        (b"INCREX", [_, key, options @ ..]) => {
            strings_with_options::add(key, options, protocol, held, replies)?
        }
        (b"SET", [_, key, value, options @ ..]) => {
            let options = read_options(options);
            set(key, value, options, protocol, held, replies)?;
        }
        (b"SETEX" | b"PSETEX", [_, key, time, value]) => {
            let (unit, command) = if name == b"SETEX" {
                (1000, "setex")
            } else {
                (1, "psetex")
            };
            let options = read_expiry(time, unit, now(), 1, command).map(|expiry| SetOptions {
                expiry: Some(expiry),
                ..SetOptions::default()
            });
            set(key, value, options, protocol, held, replies)?;
        }
        (b"SETNX", [_, key, value]) => {
            let options = SetOptions {
                condition: Some(false),
                reply: SetReply::Number,
                ..SetOptions::default()
            };
            set(key, value, Ok(options), protocol, held, replies)?;
        }
        (b"MSET", [_, pairs @ ..]) if !pairs.is_empty() && pairs.len() % 2 == 0 => {
            set_all(pairs.as_chunks_mut().0, false, held)?;
            replies.extend(b"+OK\r\n");
        }
        (b"MSETEX", [_, count, words @ ..]) if words.len() > 1 => {
            strings_with_options::set_all(count, words, held, replies)?;
        }
        (b"MSETNX", [_, pairs @ ..]) if !pairs.is_empty() && pairs.len() % 2 == 0 => {
            let is_set = set_all(pairs.as_chunks_mut().0, true, held)?;
            write!(replies, ":{}\r\n", i32::from(is_set)).ok()?;
        }
        (b"GETSET", [_, key, value]) => {
            let options = SetOptions {
                reply: SetReply::Before,
                ..SetOptions::default()
            };
            set(key, value, Ok(options), protocol, held, replies)?;
        }
        (b"GETEX", [_, key, options @ ..]) => {
            get_and_expire(key, options, protocol, held, replies)?
        }
        (b"STRLEN", [_, key]) => length(key, held, replies)?,
        (b"APPEND", [_, key, added]) => append(key, added, held, replies)?,
        (b"INCRBYFLOAT", [_, key, step]) => add_float(key, step, held, replies)?,
        (b"GETRANGE" | b"SUBSTR", [_, key, first, last]) => part(key, first, last, held, replies)?,
        (b"SETRANGE", [_, key, position, added]) => write_at(key, position, added, held, replies)?,
        (b"SETBIT", [_, _, _, _])
        | (b"GETBIT", [_, _, _])
        | (b"BITCOUNT", [_, _, ..])
        | (b"BITPOS", [_, _, _, ..]) => bits::run(name, &request[1], &request[2..], held, replies)?,
        (b"BITOP", [_, operation, target, sources @ ..]) if !sources.is_empty() => {
            bit_operations::store(operation, target, sources, held, replies)?
        }
        (b"BITFIELD" | b"BITFIELD_RO", [_, key, words @ ..]) => {
            let only_reads = name == b"BITFIELD_RO";
            bit_fields::run(key, words, only_reads, protocol, held, replies)?
        }
        (b"PFADD" | b"PFCOUNT" | b"PFMERGE", [_, keys @ ..]) if !keys.is_empty() => {
            hyperloglog::run(name, keys, held, replies)?
        }
        (b"LCS", [_, _, _, ..]) => {
            crate::lcs::run(&request[1..3], &request[3..], protocol, held, replies)?
        }
        (b"GETDEL", [_, key]) => get_and_remove(key, protocol, held, replies)?,
        (b"DELEX", [_, key, condition, value]) => match condition.to_ascii_uppercase().as_slice() {
            b"IFEQ" => remove_if(key, value, true, held, replies)?,
            b"IFNE" => remove_if(key, value, false, held, replies)?,
            _ => replies.extend(SYNTAX_ERROR.as_bytes()),
        },
        (b"DELIFEQ", [_, key, value]) => remove_if(key, value, true, held, replies)?,
        _ => wrong_number(name, replies),
    }
    Some(())
}
