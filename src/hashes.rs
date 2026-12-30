use std::io::Write;
use std::mem;

use crate::{
    Group, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, WRONG_TYPE, add_step, bulk,
    change_group_at, change_hash, commands, field_expiry, fields_with_options, lists, missing,
    parse_number, path_hashes, read_hash, scan, wrong_number,
};

pub const WRONG_COUNT: &str =
    "-ERR numfields should be greater than 0 and match the provided number of fields\r\n";

fn get_and_remove(
    key: &[u8],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let mut values = Vec::new();
    let mut removed = Vec::new();
    let result = match read_fields(options) {
        Ok(fields) => change_group_at(key, None, None, held, |group, now| {
            let Group::Hash(hash) = group else {
                return Err(WRONG_TYPE);
            };
            for field in fields {
                values.push(hash.get_at(field, now).map(Key::from));
                removed.extend(hash.remove(field, now));
            }
            Ok(((), 0))
        })?,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        replies.extend(error.as_bytes());
        return Some(());
    }
    values.resize(options.len() - 2, None);
    write!(replies, "*{}\r\n", values.len()).ok()?;
    for value in values {
        match value {
            Some(value) => bulk(&value, replies)?,
            None => missing(protocol, replies),
        }
    }
    Some(())
}

pub fn read_fields(options: &[Key]) -> Outcome<&[Key]> {
    let (start, fields) = options.split_at(2);
    if !start[0].eq_ignore_ascii_case(b"FIELDS") {
        return Err(SYNTAX_ERROR);
    }
    let count = parse_number(&start[1], i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    if fields.is_empty() || count != fields.len() as i64 {
        return Err(WRONG_COUNT);
    }
    Ok(fields)
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let length = request.len();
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
            change_hash(key, fields.len() / 2, held, replies, |hash, now| {
                let mut added = 0;
                hash.reserve(fields);
                for pair in fields.as_chunks_mut().0 {
                    let (is_new, before) = hash.set(pair, Some(NEVER), now);
                    added += i64::from(is_new);
                    replaced.extend(before.filter(|before| !before.is_empty()));
                }
                Ok((name == b"HSET").then_some(added))
            })?;
        }
        (b"HSETNX", [_, key, field, value]) => change_hash(key, 1, held, replies, |hash, now| {
            if hash.get_at(field, now).is_some() {
                return Err(":0\r\n");
            }
            hash.set(&mut [mem::take(field), mem::take(value)], None, now);
            Ok(Some(1))
        })?,
        (b"HDEL", [_, key, fields @ ..]) if !fields.is_empty() => {
            let mut removed = Vec::new();
            change_hash(key, 0, held, replies, |hash, now| {
                removed.extend(fields.iter().filter_map(|field| hash.remove(field, now)));
                Ok(Some(removed.len() as i64))
            })?;
        }
        (b"HGETDEL", [_, key, options @ ..]) if options.len() > 2 => {
            get_and_remove(key, options, protocol, held, replies)?
        }
        (b"HGETEX", [_, key, words @ ..]) if words.len() > 2 => {
            fields_with_options::get(key, words, protocol, held, replies)?
        }
        (b"HSETEX", [_, key, words @ ..]) if words.len() > 3 => {
            fields_with_options::set(key, words, held, replies)?
        }
        (b"HEXPIRE" | b"HPEXPIRE" | b"HEXPIREAT" | b"HPEXPIREAT", [_, key, time, words @ ..])
            if words.len() > 2 =>
        {
            field_expiry::expire(name, key, time, words, held, replies)?
        }
        (b"HTTL" | b"HPTTL" | b"HEXPIRETIME" | b"HPEXPIRETIME", [_, key, words @ ..])
            if words.len() > 2 =>
        {
            field_expiry::show(name, key, words, held, replies)?
        }
        (b"HPERSIST", [_, key, words @ ..]) if words.len() > 2 => {
            field_expiry::persist(key, words, held, replies)?
        }
        (b"HINCRBY", [_, key, field, step]) => match parse_number(step, i64::MIN..=i64::MAX) {
            Some(step) => change_hash(key, 1, held, replies, |hash, now| {
                let before = hash.get_at(field, now);
                let sum = add_step(before, step, "-ERR hash value is not an integer\r\n")?;
                hash.set(
                    &mut [mem::take(field), sum.to_string().into_bytes().into()],
                    None,
                    now,
                );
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
        (_, [_, key, words @ ..])
            if name.starts_with(b"PH")
                && commands::find(name).is_some_and(|command| command.1.contains(&length)) =>
        {
            path_hashes::run(name, key, words, protocol, held, replies)?
        }
        _ => wrong_number(name, replies),
    }
    Some(())
}
