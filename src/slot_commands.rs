use std::cmp::Reverse;
use std::io::Write;
use std::ops::RangeInclusive;

use crate::cluster::{NOT_A_SLOT, list_served, map, read_slot};
use crate::slots::SLOTS;
use crate::{Key, Locks, Outcome, SYNTAX_ERROR, keys, parse_number};

const BAD_METRIC: &str = "-ERR Unrecognized sort metric for ORDERBY.\r\n";
const BAD_LIMIT: &str =
    "-ERR Limit has to lie in between 1 and 16384 (maximum number of slots).\r\n";
const TWICE: &str = "-ERR Multiple filters of the same type are disallowed.\r\n";

struct Order {
    limit: usize,
    is_rising: bool,
}

struct Wanted {
    slots: RangeInclusive<usize>,
    order: Option<Order>,
}

fn refuse(word: &Key) -> String {
    let word = String::from_utf8_lossy(word);
    let start = "-ERR unknown subcommand or wrong number of arguments for";
    format!("{start} '{word}'. Try CLUSTER HELP.\r\n")
}

fn read(text: &[u8]) -> Outcome<usize> {
    read_slot(text, NOT_A_SLOT).or(Err(NOT_A_SLOT))
}

fn read_flush(word: &Key, words: &[Key]) -> Result<usize, String> {
    (words.len() < 3).then_some(()).ok_or(refuse(word))?;
    let slot = read(&words[0])?;
    let has_mode = words[1..].iter().all(keys::is_mode);
    Ok(has_mode.then_some(slot).ok_or(SYNTAX_ERROR)?)
}

pub fn flush(word: &Key, words: &[Key], held: &mut Locks, replies: &mut Vec<u8>) -> Option<()> {
    match read_flush(word, words) {
        Ok(slot) => {
            keys::remove_slot(slot, held)?;
            replies.extend(b"+OK\r\n");
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn read_range(first: &[u8], last: &[u8]) -> Result<RangeInclusive<usize>, String> {
    let (first, last) = (read(first)?, read(last)?);
    let error =
        format!("-ERR Start slot number {first} is greater than end slot number {last}\r\n");
    (first <= last).then_some(first..=last).ok_or(error)
}

fn read_order(metric: &[u8], mut options: &[Key]) -> Outcome<Order> {
    let is_known = metric.eq_ignore_ascii_case(b"key-count");
    is_known.then_some(()).ok_or(BAD_METRIC)?;
    let (mut limit, mut is_rising) = (None, None);
    while let [option, rest @ ..] = options {
        let (is_new, rest) = match (&*option.to_ascii_uppercase(), rest) {
            (b"LIMIT", [count, rest @ ..]) => {
                let count = parse_number(count, 1..=SLOTS as i64).ok_or(BAD_LIMIT)?;
                (limit.replace(count as usize).is_none(), rest)
            }
            (b"ASC", _) => (is_rising.replace(true).is_none(), rest),
            (b"DESC", _) => (is_rising.replace(false).is_none(), rest),
            _ => return Err(SYNTAX_ERROR),
        };
        is_new.then_some(()).ok_or(TWICE)?;
        options = rest;
    }
    Ok(Order {
        limit: limit.unwrap_or(SLOTS),
        is_rising: is_rising.unwrap_or(false),
    })
}

fn read_wanted(word: &Key, words: &[Key]) -> Result<Wanted, String> {
    match (&*words[0].to_ascii_uppercase(), &words[1..]) {
        (b"SLOTSRANGE", [first, last]) => Ok(Wanted {
            slots: read_range(first, last)?,
            order: None,
        }),
        (b"ORDERBY", [metric, options @ ..]) => Ok(Wanted {
            slots: 0..=SLOTS - 1,
            order: Some(read_order(metric, options)?),
        }),
        _ => Err(refuse(word)),
    }
}

fn count_keys(slots: Vec<usize>, held: &mut Locks) -> Option<Vec<(usize, usize)>> {
    let counts = slots.into_iter().map(|slot| {
        let count = keys::read_present(slot, held, |table| table.rows.items.len());
        Some((slot, count?))
    });
    counts.collect()
}

impl Order {
    fn sort(&self, counts: &mut Vec<(usize, usize)>) {
        if self.is_rising {
            counts.sort_by_key(|(_, count)| *count);
        } else {
            counts.sort_by_key(|(_, count)| Reverse(*count));
        }
        counts.truncate(self.limit);
    }
}

fn write_stats(
    wanted: Wanted,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let mut counts = count_keys(list_served(wanted.slots)?, held)?;
    wanted
        .order
        .iter()
        .for_each(|order| order.sort(&mut counts));
    let head = map(protocol, 1);
    write!(replies, "*{}\r\n", counts.len()).ok()?;
    for (slot, count) in counts {
        write!(
            replies,
            "*2\r\n:{slot}\r\n{head}$9\r\nkey-count\r\n:{count}\r\n"
        )
        .ok()?;
    }
    Some(())
}

pub fn show_stats(
    word: &Key,
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match read_wanted(word, words) {
        Ok(wanted) => write_stats(wanted, protocol, held, replies)?,
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}
