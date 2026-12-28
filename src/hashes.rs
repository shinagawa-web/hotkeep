use std::mem;

use crate::{
    Key, Locks, NOT_A_NUMBER, add_step, change_hash, lists, parse_number, read_hash, scan,
    wrong_number,
};

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"HGET" | b"HEXISTS", [_, _, _])
        | (b"HMGET", [_, _, _, ..])
        | (b"HGETALL" | b"HLEN" | b"HKEYS" | b"HVALS", [_, _]) => {
            read_hash(name, request, protocol, held, replies)?
        }
        (b"HSET" | b"HMSET", [_, key, fields @ ..])
            if !fields.is_empty() && fields.len() % 2 == 0 =>
        {
            let mut replaced = Vec::new();
            change_hash(key, true, held, replies, |hash| {
                hash.reserve(fields);
                for pair in fields.as_chunks_mut().0 {
                    replaced.extend(hash.insert(pair));
                }
                let added = (fields.len() / 2 - replaced.len()) as i64;
                Ok((name == b"HSET").then_some(added))
            })?;
        }
        (b"HSETNX", [_, key, field, value]) => change_hash(key, true, held, replies, |hash| {
            if hash.get(field).is_some() {
                return Err(":0\r\n");
            }
            hash.insert(&mut [mem::take(field), mem::take(value)]);
            Ok(Some(1))
        })?,
        (b"HDEL", [_, key, fields @ ..]) if !fields.is_empty() => {
            let mut removed = Vec::new();
            change_hash(key, false, held, replies, |hash| {
                removed.extend(fields.iter().filter_map(|field| hash.remove(field)));
                Ok(Some(removed.len() as i64))
            })?;
        }
        (b"HINCRBY", [_, key, field, step]) => match parse_number(step, i64::MIN..=i64::MAX) {
            Some(step) => change_hash(key, true, held, replies, |hash| {
                let before = hash.get(field);
                let sum = add_step(before, step, "-ERR hash value is not an integer\r\n")?;
                hash.insert(&mut [mem::take(field), sum.to_string().into_bytes().into()]);
                Ok(Some(sum))
            })?,
            None => replies.extend(NOT_A_NUMBER.as_bytes()),
        },
        (b"HSCAN", [_, key, cursor, options @ ..]) => {
            scan::fields(name, key, cursor, options, held, replies)?
        }
        (b"HINCRBYFLOAT", [_, key, field, step]) => {
            lists::add_float(key, field, step, held, replies)?
        }
        (b"HSTRLEN", [_, key, field]) => lists::value_length(key, field, held, replies)?,
        (b"HRANDFIELD", [_, key, options @ ..]) => {
            lists::pick(key, options, protocol, held, replies)?
        }
        _ => wrong_number(name, replies),
    }
    Some(())
}
