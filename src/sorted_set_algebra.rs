use std::collections::HashMap;
use std::io::Write;
use std::mem;

use crate::blocking::nothing;
use crate::commands::split_keys;
use crate::counts;
use crate::lists::read_pick;
use crate::sets::{check_length, choose_positions};
use crate::sorted_set::{SortedSet, change, read, read_score, reply_score};
use crate::whole::Shown;
use crate::{
    Group, Key, Locks, NEVER, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Set, Value, WRONG_TYPE, bulk,
    find_shard, hash_key, lock_all, lock_shard, missing, parse_number, random, wrong_number,
};

const NOT_A_WEIGHT: &str = "-ERR weight value is not a float\r\n";
const NEGATIVE_LIMIT: &str = "-ERR LIMIT can't be negative\r\n";
const NO_KEYS_TO_POP: &str = "-ERR numkeys should be greater than 0\r\n";
const NOTHING_TO_POP: &str = "-ERR count should be greater than 0\r\n";

type Scored<'a> = (&'a [u8], f64);

#[derive(Clone, Copy)]
enum Source<'a> {
    Missing,
    Plain(&'a Set, &'a Shown),
    Sorted(&'a SortedSet),
}

struct Options {
    weights: Vec<f64>,
    aggregate: fn(f64, f64) -> f64,
    with_scores: bool,
    limit: usize,
}

impl<'a> Source<'a> {
    fn find(key: &[u8], shown: &'a Shown, held: &'a Locks) -> Outcome<Self> {
        let hash = hash_key(key);
        let item = counts::found(held[&find_shard(hash)].get(hash, key));
        match item.map(|item| item.value().group()).transpose()? {
            Some(Group::Set(set)) => Ok(Source::Plain(set, shown)),
            Some(Group::SortedSet(set)) => Ok(Source::Sorted(set)),
            Some(_) => Err(WRONG_TYPE),
            None => Ok(Source::Missing),
        }
    }

    fn len(self) -> usize {
        match self {
            Source::Missing => 0,
            Source::Plain(set, _) => set.len(),
            Source::Sorted(set) => set.len(),
        }
    }

    fn score(self, name: &[u8]) -> Option<f64> {
        match self {
            Source::Missing => None,
            Source::Plain(set, _) => set.contains(name).then_some(1.0),
            Source::Sorted(set) => set.score(name),
        }
    }

    fn members(self) -> Box<dyn Iterator<Item = Scored<'a>> + 'a> {
        match self {
            Source::Missing => Box::new([].into_iter()),
            Source::Plain(set, shown) => Box::new(set.names(shown).map(|name| (name, 1.0))),
            Source::Sorted(set) => set.members(),
        }
    }
}

fn number_or_zero(score: f64) -> f64 {
    if score.is_nan() { 0.0 } else { score + 0.0 }
}

fn sum(one: f64, other: f64) -> f64 {
    number_or_zero(one + other)
}

fn combine(
    command: &[u8],
    target: Option<&mut Key>,
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (keys, options) = match read_keys(command, words) {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error.into_bytes());
            return Some(());
        }
    };
    lock_all(target.as_deref().into_iter().chain(keys), held)?;
    let shown = vec![Shown::new(); keys.len()];
    let sources = keys.iter().zip(&shown);
    let sources = sources.map(|(key, shown)| Source::find(key, shown, held));
    let sources = sources.collect::<Outcome<Vec<_>>>();
    let read = sources.and_then(|found| Ok((found, read_options(command, options, keys.len())?)));
    let (sources, options) = match read {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let mut sources: Vec<_> = sources.into_iter().zip(options.weights).collect();
    if !command.starts_with(b"ZDIFF") {
        sources.sort_by_key(|(source, _)| source.len());
    }
    if command == b"ZINTERCARD" {
        let found = intersect(&sources, options.aggregate)?;
        return write!(replies, ":{}\r\n", found.take(options.limit).count()).ok();
    }
    let mut members: Vec<_> = if command.starts_with(b"ZUNION") {
        unite(&sources, options.aggregate)
    } else if command.starts_with(b"ZINTER") {
        intersect(&sources, options.aggregate)?.collect()
    } else {
        subtract(&sources)?
    };
    members.sort_unstable_by(|(one, first), (other, second)| {
        first.total_cmp(second).then_with(|| one.cmp(other))
    });
    let Some(target) = target else {
        write_length(members.len(), options.with_scores, protocol, replies)?;
        return members
            .into_iter()
            .try_for_each(|member| write_member(member, options.with_scores, protocol, replies));
    };
    let count = members.len();
    let set = SortedSet::from_sorted(&members);
    let hash = hash_key(target);
    let mut table = lock_shard(hash, held)?;
    let replaced = if count == 0 {
        table.remove_replaced(hash, target)
    } else {
        let value = Value::Group(Box::new(Group::SortedSet(set)));
        table.insert(hash, mem::take(target), value, NEVER)
    };
    drop(table);
    held.let_go();
    drop(replaced);
    write!(replies, ":{count}\r\n").ok()
}

fn unite<'a>(sources: &[(Source<'a>, f64)], aggregate: fn(f64, f64) -> f64) -> Vec<Scored<'a>> {
    let mut scores = HashMap::new();
    for (source, weight) in sources {
        for (name, score) in source.members() {
            let score = number_or_zero(score * weight);
            let total = scores.entry(name);
            total
                .and_modify(|total| *total = aggregate(*total, score))
                .or_insert(score);
        }
    }
    scores.into_iter().collect()
}

fn intersect<'a>(
    sources: &[(Source<'a>, f64)],
    aggregate: fn(f64, f64) -> f64,
) -> Option<impl Iterator<Item = Scored<'a>>> {
    let ((smallest, weight), others) = sources.split_first()?;
    Some(smallest.members().filter_map(move |(name, score)| {
        let first = number_or_zero(score * weight);
        let total = others.iter().try_fold(first, |total, (source, weight)| {
            let score = number_or_zero(source.score(name)? * weight);
            Some(aggregate(total, score))
        });
        Some((name, total?))
    }))
}

fn subtract<'a>(sources: &[(Source<'a>, f64)]) -> Option<Vec<Scored<'a>>> {
    let ((first, _), others) = sources.split_first()?;
    let is_left = |(name, _): &Scored| {
        let mut others = others.iter();
        others.all(|(source, _)| source.score(name).is_none())
    };
    Some(first.members().filter(is_left).collect())
}

fn read_keys<'a>(command: &[u8], words: &'a [Key]) -> Result<(&'a [Key], &'a [Key]), String> {
    let count = parse_number(&words[0], i64::MIN..=i64::MAX).ok_or(NOT_A_NUMBER)?;
    if count < 1 {
        let name = String::from_utf8_lossy(command).to_lowercase();
        return Err(format!(
            "-ERR at least 1 input key is needed for '{name}' command\r\n"
        ));
    }
    Ok(split_keys(&words[0], &words[1..], SYNTAX_ERROR)?)
}

fn read_options(command: &[u8], words: &[Key], count: usize) -> Outcome<Options> {
    let is_card = command == b"ZINTERCARD";
    let has_weights = !is_card && !command.starts_with(b"ZDIFF");
    let shows_scores = !is_card && !command.ends_with(b"STORE");
    let mut options = Options {
        weights: vec![1.0; count],
        aggregate: sum,
        with_scores: false,
        limit: usize::MAX,
    };
    let mut rest = words;
    while let [word, after @ ..] = rest {
        rest = after;
        match (word.to_ascii_uppercase().as_slice(), after) {
            (b"WITHSCORES", _) if shows_scores => options.with_scores = true,
            (b"WEIGHTS", _) if has_weights && after.len() >= count => {
                let weights = after[..count].iter().map(|weight| read_score(weight));
                options.weights = weights.collect::<Option<_>>().ok_or(NOT_A_WEIGHT)?;
                rest = &after[count..];
            }
            (b"AGGREGATE", [how, after @ ..]) if has_weights => {
                options.aggregate = match how.to_ascii_uppercase().as_slice() {
                    b"SUM" => sum,
                    b"MIN" => f64::min,
                    b"MAX" => f64::max,
                    _ => return Err(SYNTAX_ERROR),
                };
                rest = after;
            }
            (b"LIMIT", [limit, after @ ..]) if is_card => {
                options.limit = match parse_number(limit, 0..=i64::MAX).ok_or(NEGATIVE_LIMIT)? {
                    0 => usize::MAX,
                    limit => limit as usize,
                };
                rest = after;
            }
            _ => return Err(SYNTAX_ERROR),
        }
    }
    Ok(options)
}

fn write_length(
    count: usize,
    with_scores: bool,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let parts = 1 + usize::from(with_scores && protocol != 3);
    write!(replies, "*{}\r\n", count * parts).ok()
}

fn write_member(
    (name, score): Scored,
    with_scores: bool,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    if with_scores && protocol == 3 {
        replies.extend(b"*2\r\n");
    }
    bulk(name, replies)?;
    if with_scores {
        reply_score(Some(score), protocol, replies)?;
    }
    Some(())
}

pub fn pop_first(
    words: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (keys, reversed, count) = match read_pop(words) {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    pop_from(keys, reversed, Some(count), protocol, held, replies)
}

pub fn pop_from(
    keys: &[Key],
    reversed: bool,
    count: Option<usize>,
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    lock_all(keys.iter(), held)?;
    let mut popped = Ok(None);
    for key in keys {
        popped = change(key, held, |set| {
            replies.extend(if count.is_some() {
                b"*2\r\n"
            } else {
                b"*3\r\n"
            });
            bulk(key, replies)?;
            let mut members = Vec::new();
            let most = count.unwrap_or(1);
            let removed = set.pop(most, reversed, count.is_some(), protocol, &mut members);
            let shown = match count {
                Some(_) => &members,
                None => members.strip_prefix(b"*2\r\n")?,
            };
            replies.extend(shown);
            removed
        })?;
        if !matches!(popped, Ok(None)) {
            break;
        }
    }
    match popped {
        Ok(Some(removed)) => {
            held.let_go();
            drop(removed?);
        }
        Ok(None) => replies.extend(nothing(protocol).as_bytes()),
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

pub fn read_pop(words: &[Key]) -> Outcome<(&[Key], bool, usize)> {
    parse_number(&words[0], 1..=i64::MAX).ok_or(NO_KEYS_TO_POP)?;
    let (keys, options) = split_keys(&words[0], &words[1..], SYNTAX_ERROR)?;
    let (side, options) = options.split_first().ok_or(SYNTAX_ERROR)?;
    let reversed = side.eq_ignore_ascii_case(b"MAX");
    if !reversed && !side.eq_ignore_ascii_case(b"MIN") {
        return Err(SYNTAX_ERROR);
    }
    match options {
        [] => Ok((keys, reversed, 1)),
        [word, count, after @ ..] if word.eq_ignore_ascii_case(b"COUNT") => {
            let count = parse_number(count, 1..=i64::MAX).ok_or(NOTHING_TO_POP)?;
            let read = (keys, reversed, count as usize);
            after.is_empty().then_some(read).ok_or(SYNTAX_ERROR)
        }
        _ => Err(SYNTAX_ERROR),
    }
}

fn random_members(
    key: &[u8],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let (count, with_scores) = match read_pick(options, b"WITHSCORES") {
        Ok(read) => read,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    read(key, held, replies, |set, replies| {
        let Some(count) = count else {
            match set.member(random() % set.len().max(1)) {
                Some((name, _)) => bulk(name, replies)?,
                None => missing(protocol, replies),
            }
            return Some(());
        };
        let positions = choose_positions(count, set.len())?;
        let start = replies.len();
        write_length(positions.len(), with_scores, protocol, replies)?;
        for position in positions {
            write_member(set.member(position)?, with_scores, protocol, replies)?;
            check_length(count, start, replies)?;
        }
        Some(())
    })
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"ZUNION" | b"ZINTER" | b"ZDIFF" | b"ZINTERCARD", [_, words @ ..]) if words.len() > 1 => {
            combine(name, None, words, protocol, held, replies)?
        }
        (b"ZUNIONSTORE" | b"ZINTERSTORE" | b"ZDIFFSTORE", [_, target, words @ ..])
            if words.len() > 1 =>
        {
            combine(name, Some(target), words, protocol, held, replies)?
        }
        (b"ZMPOP", [_, words @ ..]) if words.len() > 2 => {
            pop_first(words, protocol, held, replies)?
        }
        (b"ZRANDMEMBER", [_, key, options @ ..]) => {
            random_members(key, options, protocol, held, replies)?
        }
        _ => wrong_number(name, replies),
    }
    Some(())
}
