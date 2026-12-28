use std::io::Write;

use crate::{
    Key, Locks, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Value, bulk, find_shard, hash_key, lock_all,
    parse_number,
};

const MEMORY_LIMIT: usize = 256 * 1024 * 1024;
const BITS: usize = u64::BITS as usize;
const BYTES: usize = 256;

const NOT_TEXT: &str = "-ERR The specified keys must contain string values\r\n";
const LENGTH_AND_INDEXES: &str =
    "-ERR If you want both the length and indexes, please just use IDX.\r\n";
const TOO_LONG: &str = "-ERR the values are too long for LCS\r\n";

#[derive(Default)]
struct Options {
    length: bool,
    indexes: bool,
    with_lengths: bool,
    shortest: i64,
}

struct Match {
    first: usize,
    second: usize,
    length: usize,
}

pub fn run(
    keys: &[Key],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let is_alone = held.is_empty();
    lock_all(keys.iter(), held)?;
    let request = read_request(keys, options, held);
    if is_alone {
        held.clear();
    }
    match request {
        Ok((first, second, options)) => {
            let matches = find_matches(&first, &second);
            reply(&first, &matches, &options, protocol, replies)?;
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn read_request(keys: &[Key], options: &[Key], held: &Locks) -> Outcome<(Key, Key, Options)> {
    let first = read_text(&keys[0], held)?;
    let second = read_text(&keys[1], held)?;
    let options = read_options(options)?;
    let memory = (first.len() + BYTES).saturating_mul(second.len().div_ceil(BITS) * 8);
    (memory <= MEMORY_LIMIT).then_some(()).ok_or(TOO_LONG)?;
    Ok((first.into(), second.into(), options))
}

fn read_text<'a>(key: &[u8], held: &'a Locks) -> Outcome<&'a [u8]> {
    let hash = hash_key(key);
    let item = held[&find_shard(hash)].get(hash, key);
    match item.map(|item| &item.value) {
        Some(Value::Text(text)) => Ok(text),
        Some(Value::Group(_)) => Err(NOT_TEXT),
        None => Ok(b""),
    }
}

fn read_options(options: &[Key]) -> Outcome<Options> {
    let mut chosen = Options::default();
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        match option.to_ascii_uppercase().as_slice() {
            b"LEN" => chosen.length = true,
            b"IDX" => chosen.indexes = true,
            b"WITHMATCHLEN" => chosen.with_lengths = true,
            b"MINMATCHLEN" => {
                let shortest = rest.next().ok_or(SYNTAX_ERROR)?;
                chosen.shortest =
                    parse_number(shortest, i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    if chosen.length && chosen.indexes {
        return Err(LENGTH_AND_INDEXES);
    }
    Ok(chosen)
}

fn find_matches(first: &[u8], second: &[u8]) -> Vec<Match> {
    let words = second.len().div_ceil(BITS);
    let rows = compare(first, second, words);
    let mut matches = Vec::<Match>::new();
    let (mut row, mut column) = (first.len(), second.len());
    while row > 0 && column > 0 {
        let place = column - 1;
        let bits = rows[(row - 1) * words + place / BITS];
        if first[row - 1] == second[place] {
            match matches.last_mut() {
                Some(last) if (last.first, last.second) == (row, column) => {
                    last.first -= 1;
                    last.second -= 1;
                    last.length += 1;
                }
                _ => matches.push(Match {
                    first: row - 1,
                    second: place,
                    length: 1,
                }),
            }
            row -= 1;
            column -= 1;
        } else if (bits >> (place % BITS)) & 1 == 0 {
            row -= 1;
        } else {
            column -= 1;
        }
    }
    matches
}

fn compare(first: &[u8], second: &[u8], words: usize) -> Vec<u64> {
    let mut places = vec![0; BYTES * words];
    for (place, byte) in second.iter().enumerate() {
        places[usize::from(*byte) * words + place / BITS] |= 1 << (place % BITS);
    }
    let mut rows = Vec::with_capacity(first.len() * words);
    let mut row = vec![u64::MAX; words];
    for byte in first {
        let equal = &places[usize::from(*byte) * words..][..words];
        let mut carry = false;
        for (bits, equal) in row.iter_mut().zip(equal) {
            let (sum, carried) = bits.carrying_add(*bits & equal, carry);
            *bits = sum | (*bits & !equal);
            carry = carried;
        }
        rows.extend(&row);
    }
    rows
}

fn reply(
    first: &[u8],
    matches: &[Match],
    options: &Options,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let total = matches.iter().map(|found| found.length).sum::<usize>();
    if options.length {
        return write!(replies, ":{total}\r\n").ok();
    }
    if !options.indexes {
        let parts = matches.iter().rev();
        let parts = parts.map(|found| &first[found.first..][..found.length]);
        return bulk(&parts.collect::<Vec<_>>().concat(), replies);
    }
    let is_shown = |found: &&Match| found.length as i64 >= options.shortest;
    let count = matches.iter().filter(is_shown).count();
    let start = if protocol == 3 { "%2" } else { "*4" };
    write!(replies, "{start}\r\n$7\r\nmatches\r\n*{count}\r\n").ok()?;
    for found in matches.iter().filter(is_shown) {
        let parts = 2 + usize::from(options.with_lengths);
        write!(replies, "*{parts}\r\n").ok()?;
        for start in [found.first, found.second] {
            let end = start + found.length - 1;
            write!(replies, "*2\r\n:{start}\r\n:{end}\r\n").ok()?;
        }
        if options.with_lengths {
            write!(replies, ":{}\r\n", found.length).ok()?;
        }
    }
    write!(replies, "$3\r\nlen\r\n:{total}\r\n").ok()
}
