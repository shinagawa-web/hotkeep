use std::mem;

use crate::sorted_set::{NOT_A_FLOAT, read_score};
use crate::{
    Key, LENGTH_LIMIT, Locks, NEVER, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Value, WRONG_TYPE, bulk,
    change_stored, find_range, from_start, hash_key, lock_shard, missing, now, parse_number,
    read_expiry, read_positions,
};

pub const NOT_FINITE: &str = "-ERR increment would produce NaN or Infinity\r\n";
const BAD_OFFSET: &str = "-ERR offset is out of range\r\n";
const TOO_LONG: &str = "-ERR string exceeds maximum allowed size (proto-max-bulk-len)\r\n";

fn read_text(
    key: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
    read: impl FnOnce(&[u8], &mut Vec<u8>) -> Option<()>,
) -> Option<()> {
    let hash = hash_key(key);
    let shard = lock_shard(hash, held)?;
    match shard.get(hash, key).map(|item| &item.value) {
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
    let before = match shard.get(hash, key).map(|item| &item.value) {
        Some(Value::Text(text)) => Some(text.len()),
        Some(Value::Group(_)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => None,
    };
    let length = before.unwrap_or(0);
    let start = position.unwrap_or(length);
    let end = start.saturating_add(added.len());
    if end > LENGTH_LIMIT as usize {
        replies.extend(TOO_LONG.as_bytes());
        return Some(());
    }
    let mut replaced = None;
    if before.is_none() {
        replaced = shard.insert(hash, key.into(), Value::Text(Key::default()), NEVER);
    }
    let found = shard.find(hash, key)?;
    let item = &mut shard.rows.items[found];
    let memory = item.memory();
    let after = length.max(end);
    if let Value::Text(text) = &mut item.value {
        let mut bytes = mem::take(text).into_vec();
        bytes.reserve_exact(after - length);
        bytes.resize(after, 0);
        bytes[start..end].copy_from_slice(added);
        *text = bytes.into();
    }
    change_stored(memory, item.memory());
    shard.mark_changed(key);
    drop(shard);
    drop(replaced);
    replies.extend(format!(":{after}\r\n").into_bytes());
    Some(())
}

pub fn add_float(
    key: &mut Key,
    step: &[u8],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let hash = hash_key(key);
    let mut shard = lock_shard(hash, held)?;
    let (before, expiry) = match shard.get(hash, key).map(|item| (&item.value, item.expiry)) {
        Some((Value::Text(text), expiry)) => (&**text, expiry),
        Some((Value::Group(_), _)) => {
            replies.extend(WRONG_TYPE.as_bytes());
            return Some(());
        }
        None => (b"0".as_slice(), NEVER),
    };
    match sum(before, step) {
        Ok(sum) => {
            let text = sum.to_string().into_bytes();
            bulk(&text, replies)?;
            shard.insert(hash, mem::take(key), Value::Text(text.into()), expiry);
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn sum(before: &[u8], step: &[u8]) -> Outcome<f64> {
    let before = read_score(before).ok_or(NOT_A_FLOAT)?;
    let sum = before + read_score(step).ok_or(NOT_A_FLOAT)?;
    sum.is_finite().then_some(sum).ok_or(NOT_FINITE)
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
    let mut shard = lock_shard(hash, held)?;
    match shard.get(hash, key).map(|item| (&item.value, item.expiry)) {
        Some((Value::Text(text), before)) => {
            bulk(text, replies)?;
            if let Some(expiry) = expiry.filter(|expiry| before.max(*expiry) != NEVER) {
                shard.expire(hash, key, expiry);
            }
        }
        Some((Value::Group(_), _)) => replies.extend(WRONG_TYPE.as_bytes()),
        None => missing(protocol, replies),
    }
    Some(())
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
        Some((option, Some(time))) => {
            let unit = if option.starts_with(b"EX") { 1000 } else { 1 };
            let start = if option.ends_with(b"AT") { 0 } else { now() };
            read_expiry(time, unit, start, 1, "getex").map(Some)
        }
        Some((_, None)) => Ok(Some(NEVER)),
        None => Ok(None),
    }
}
