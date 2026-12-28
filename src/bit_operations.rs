use std::io::Write;
use std::mem;

use crate::{
    Key, Locks, NEVER, Outcome, SYNTAX_ERROR, Value, WRONG_TYPE, find_shard, hash_key, lock_all,
    lock_shard,
};

const ONE_SOURCE: &str = "-ERR BITOP NOT must be called with a single source key.\r\n";

pub fn store(
    operation: &[u8],
    target: &mut Key,
    sources: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let operation = operation.to_ascii_uppercase();
    if let Err(error) = check(&operation, sources) {
        replies.extend(error.as_bytes());
        return Some(());
    }
    let is_alone = held.is_empty();
    lock_all([&*target].into_iter().chain(sources), held)?;
    let texts = sources.iter().map(|key| find_text(key, held));
    let bytes = match texts.collect::<Outcome<Vec<_>>>() {
        Ok(texts) => combine(&operation, &texts),
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let length = bytes.len();
    let hash = hash_key(target);
    let mut table = lock_shard(hash, held)?;
    let replaced = if length == 0 {
        table.remove(hash, target)
    } else {
        table.insert(hash, mem::take(target), Value::Text(bytes.into()), NEVER)
    };
    drop(table);
    if is_alone {
        held.clear();
    }
    drop(replaced);
    write!(replies, ":{length}\r\n").ok()
}

fn check(operation: &[u8], sources: &[Key]) -> Outcome<()> {
    match operation {
        b"NOT" if sources.len() > 1 => Err(ONE_SOURCE),
        b"AND" | b"OR" | b"XOR" | b"NOT" => Ok(()),
        _ => Err(SYNTAX_ERROR),
    }
}

fn find_text<'a>(key: &[u8], held: &'a Locks) -> Outcome<&'a [u8]> {
    let hash = hash_key(key);
    let item = held[&find_shard(hash)].get(hash, key);
    match item.map(|item| &item.value) {
        Some(Value::Text(text)) => Ok(text),
        Some(Value::Group(_)) => Err(WRONG_TYPE),
        None => Ok(b""),
    }
}

fn combine(operation: &[u8], texts: &[&[u8]]) -> Vec<u8> {
    let longest = texts.iter().map(|text| text.len()).max().unwrap_or(0);
    let mut bytes = Vec::with_capacity(longest);
    bytes.extend(texts[0]);
    bytes.resize(longest, 0);
    if operation == b"NOT" {
        change(&mut bytes, texts[0], |_, byte| !byte);
    }
    for text in &texts[1..] {
        match operation {
            b"AND" => {
                change(&mut bytes, text, |first, second| first & second);
                bytes[text.len()..].fill(0);
            }
            b"OR" => change(&mut bytes, text, |first, second| first | second),
            _ => change(&mut bytes, text, |first, second| first ^ second),
        }
    }
    bytes
}

fn change(bytes: &mut [u8], text: &[u8], combine: impl Fn(u8, u8) -> u8) {
    for (byte, other) in bytes.iter_mut().zip(text) {
        *byte = combine(*byte, *other);
    }
}
