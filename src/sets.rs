use std::collections::{BTreeSet, HashSet};
use std::io::Write;
use std::mem;

use crate::commands::split_keys;
use crate::counts;
use crate::lists::{limit, reply_number};
use crate::whole::Shown;
use crate::{
    Group, Key, Locks, NEVER, NOT_A_COUNT, NOT_A_NUMBER, Outcome, SYNTAX_ERROR, Set, Value,
    WRONG_TYPE, bulk, bulks, change_set, find_shard, hash_key, lock_all, lock_shard, missing,
    parse_number, random, read_set, scan, set_kind, wrong_number,
};

const MOST_REPEATED: i64 = 1_000_000;
const REPEATED_BYTES: usize = 64 * 1024 * 1024;
const TRIED: usize = 4;
const LEAST_TRIED: usize = 512;

pub const COUNT_OUT_OF_RANGE: &str = "-ERR value is out of range, value must between \
    -9223372036854775807 and 9223372036854775807\r\n";

const TOO_FEW_KEYS: &str = "-ERR Number of keys can't be greater than number of args\r\n";
const NEGATIVE_LIMIT: &str = "-ERR LIMIT can't be negative\r\n";

impl Set {
    fn write_at(&self, position: usize, replies: &mut Vec<u8>) -> Option<()> {
        match self {
            Set::Small(packed) | Set::Digits(packed) | Set::Table(packed) => {
                bulk(packed.entry(position), replies)
            }
            Set::Whole(whole) => bulk(&whole.digits(position), replies),
            Set::Large(large) => bulk(&large.members.items[position].name, replies),
        }
    }

    pub fn names<'a>(&'a self, shown: &'a Shown) -> Box<dyn Iterator<Item = &'a [u8]> + 'a> {
        match self {
            Set::Small(packed) | Set::Digits(packed) | Set::Table(packed) => {
                Box::new(packed.entries(0))
            }
            Set::Whole(whole) => {
                let shown = shown.get_or_init(|| whole.all().collect());
                Box::new(shown.iter().map(|name| &**name))
            }
            Set::Large(large) => Box::new(large.members.items.iter().map(|member| &*member.name)),
        }
    }
}

pub fn contains_each(
    key: &[u8],
    names: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    read_set(key, held, replies, |set, replies| {
        write!(replies, "*{}\r\n", names.len()).ok()?;
        for name in names {
            write!(replies, ":{}\r\n", i32::from(set.contains(name))).ok()?;
        }
        Some(())
    })
}

pub fn random_members(
    key: &[u8],
    options: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let count = match read_count(options) {
        Ok(count) => count,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    read_set(key, held, replies, |set, replies| {
        let Some(count) = count else {
            match set.len() {
                0 => missing(protocol, replies),
                length => set.write_at(random() % length, replies)?,
            }
            return Some(());
        };
        let start = replies.len();
        let positions = choose_positions(count, set.len())?;
        write!(replies, "*{}\r\n", positions.len()).ok()?;
        for position in positions {
            set.write_at(position, replies)?;
            check_length(count, start, replies)?;
        }
        Some(())
    })
}

pub fn choose_positions(count: i64, length: usize) -> Option<Vec<usize>> {
    let wanted = count.unsigned_abs() as usize;
    if length == 0 || wanted >= length && count > 0 {
        return Some((0..length).collect());
    }
    if count < 0 {
        let choose = || (0..wanted).map(|_| random() % length).collect();
        return (count >= -MOST_REPEATED).then(choose);
    }
    let mut chosen = BTreeSet::new();
    for last in length - wanted..length {
        if !chosen.insert(random() % (last + 1)) {
            chosen.insert(last);
        }
    }
    Some(chosen.into_iter().collect())
}

pub fn check_length(count: i64, start: usize, replies: &[u8]) -> Option<()> {
    (count > 0 || replies.len() - start < REPEATED_BYTES).then_some(())
}

fn read_count(options: &[Key]) -> Outcome<Option<i64>> {
    match options {
        [] => Ok(None),
        [count] => match parse_number(count, i64::MIN..=i64::MAX) {
            Some(i64::MIN) => Err(COUNT_OUT_OF_RANGE),
            Some(count) => Ok(Some(count)),
            None => Err(NOT_A_NUMBER),
        },
        _ => Err(SYNTAX_ERROR),
    }
}

pub fn move_member(
    from: &[u8],
    to: &[u8],
    name: &mut Key,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    lock_all([from, to].into_iter(), held)?;
    match can_move(from, to, name, held) {
        Ok(is_found) => {
            if is_found && from != to {
                let mut expired = None;
                if matches!(find_set(to, held), Ok(None)) {
                    let hash = hash_key(to);
                    expired = lock_shard(hash, held)?.remove(hash, to);
                }
                let removed = change_set(from, false, held, |set| set.remove(name))?;
                let added = change_set(to, true, held, |set| set.add(name))?;
                held.let_go();
                drop((expired, removed, added));
            }
            write!(replies, ":{}\r\n", i32::from(is_found)).ok()?;
        }
        Err(error) => replies.extend(error.as_bytes()),
    }
    Some(())
}

fn can_move(from: &[u8], to: &[u8], name: &[u8], held: &Locks) -> Outcome<bool> {
    let target = find_set(to, held);
    let Some(source) = find_set(from, held)? else {
        return Ok(false);
    };
    target?;
    Ok(source.contains(name))
}

pub fn combine(
    command: &[u8],
    target: Option<&mut Key>,
    sources: &[Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let keys = target.as_deref().into_iter().chain(sources);
    lock_all(keys, held)?;
    let empty = Set::default();
    let sets = sources
        .iter()
        .map(|key| Ok(counts::found(find_set(key, held)?).unwrap_or(&empty)));
    let shown = vec![Shown::new(); sources.len()];
    let names = match sets.collect::<Outcome<Vec<_>>>() {
        Ok(sets) => combine_names(command, sets, &shown)?,
        Err(error) => {
            replies.extend(error.as_bytes());
            return Some(());
        }
    };
    let Some(target) = target else {
        return bulks(set_kind(protocol), names.len(), names.iter(), replies);
    };
    let mut set = Set::default();
    for name in names {
        set.add(&mut name.into());
    }
    let count = set.len();
    let hash = hash_key(target);
    let mut table = lock_shard(hash, held)?;
    let replaced = if count == 0 {
        table.remove_replaced(hash, target)
    } else {
        let value = Value::Group(Box::new(Group::Set(set)));
        table.insert(hash, mem::take(target), value, NEVER)
    };
    drop(table);
    held.let_go();
    drop(replaced);
    write!(replies, ":{count}\r\n").ok()
}

fn combine_names<'a>(
    command: &[u8],
    mut sets: Vec<&'a Set>,
    shown: &'a [Shown],
) -> Option<Vec<&'a [u8]>> {
    if command.starts_with(b"SUNION") {
        let names = sets.iter().zip(shown);
        let names = names.flat_map(|(set, shown)| set.names(shown));
        return Some(names.collect::<HashSet<_>>().into_iter().collect());
    }
    let is_inter = command.starts_with(b"SINTER");
    if is_inter {
        sets.sort_by_key(|set| set.len());
    }
    let (first, others) = sets.split_first()?;
    let is_wanted = |name: &&[u8]| others.iter().all(|set| set.contains(name) == is_inter);
    Some(first.names(&shown[0]).filter(is_wanted).collect())
}

fn count_shared(
    count: &[u8],
    arguments: &[Key],
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let shared = match read_shared(count, arguments) {
        Ok((sources, most)) => {
            lock_all(sources.iter(), held)?;
            count_names(sources, most, held)
        }
        Err(error) => Err(error),
    };
    reply_number(shared.map(Some), replies)
}

fn read_shared<'a>(count: &[u8], arguments: &'a [Key]) -> Outcome<(&'a [Key], usize)> {
    let (sources, options) = split_keys(count, arguments, TOO_FEW_KEYS)?;
    let mut most = usize::MAX;
    for option in options.chunks(2) {
        most = match option {
            [name, number] if name.eq_ignore_ascii_case(b"LIMIT") => {
                limit(parse_number(number, 0..=i64::MAX).ok_or(NEGATIVE_LIMIT)? as u64)
            }
            _ => return Err(SYNTAX_ERROR),
        };
    }
    Ok((sources, most))
}

fn count_names(sources: &[Key], most: usize, held: &Locks) -> Outcome<usize> {
    let empty = Set::default();
    let sets = sources
        .iter()
        .map(|key| Ok(counts::found(find_set(key, held)?).unwrap_or(&empty)));
    let mut sets = sets.collect::<Outcome<Vec<_>>>()?;
    sets.sort_by_key(|set| set.len());
    let is_shared = |name: &[u8]| sets[1..].iter().all(|set| set.contains(name));
    Ok(match sets[0] {
        Set::Small(packed) | Set::Digits(packed) | Set::Table(packed) => {
            let names = packed.entries(0).filter(|name| is_shared(name));
            names.take(most).count()
        }
        Set::Whole(whole) => {
            count_places(whole.len(), most, |place| is_shared(&whole.digits(place)))
        }
        Set::Large(large) => {
            let members = &large.members.items;
            count_places(members.len(), most, |place| is_shared(&members[place].name))
        }
    })
}

fn count_places(length: usize, most: usize, is_shared: impl Fn(usize) -> bool) -> usize {
    let is_tried = length >= LEAST_TRIED && most < length;
    let mut tried = (1..=if is_tried { TRIED } else { 0 }).map(|part| length * part / (TRIED + 1));
    let start = tried.find(|place| is_shared(*place)).unwrap_or_default();
    let places = (start..length).chain(0..start);
    places.filter(|place| is_shared(*place)).take(most).count()
}

fn find_set<'a>(key: &[u8], held: &'a Locks) -> Outcome<Option<&'a Set>> {
    let hash = hash_key(key);
    let item = held[&find_shard(hash)].get(hash, key);
    match item.map(|item| item.value().group()) {
        Some(Ok(Group::Set(set))) => Ok(Some(set)),
        Some(_) => Err(WRONG_TYPE),
        None => Ok(None),
    }
}

pub fn run(
    name: &[u8],
    request: &mut [Key],
    protocol: i64,
    held: &mut Locks,
    replies: &mut Vec<u8>,
) -> Option<()> {
    match (name, &mut *request) {
        (b"SADD" | b"SREM", [_, key, names @ ..]) if !names.is_empty() => {
            let mut removed = Vec::new();
            let changed = change_set(key, name == b"SADD", held, |set| {
                if name == b"SADD" {
                    let before = set.len();
                    let is_table = set.is_table_after(names);
                    let taken = set.begin(names);
                    for name in &mut names[taken..] {
                        set.add(name);
                    }
                    if is_table {
                        set.become_table();
                    }
                    return set.len() - before;
                }
                removed.extend(names.iter().filter_map(|name| set.remove(name)));
                removed.len()
            })?;
            match changed {
                Ok(count) => write!(replies, ":{}\r\n", count.unwrap_or(0)).ok()?,
                Err(error) => replies.extend(error.as_bytes()),
            }
        }
        (b"SMEMBERS", [_, key]) => read_set(key, held, replies, |set, replies| {
            set.write(set_kind(protocol), replies)
        })?,
        (b"SISMEMBER", [_, key, member]) => read_set(key, held, replies, |set, replies| {
            write!(replies, ":{}\r\n", i32::from(set.contains(member))).ok()
        })?,
        (b"SISMEMBER", [_, key, member, option]) if option.eq_ignore_ascii_case(b"XX") => {
            read_set(key, held, replies, |set, replies| {
                let is_missing = set.len() == 0;
                let found = i32::from(set.contains(member)) - i32::from(is_missing);
                write!(replies, ":{found}\r\n").ok()
            })?
        }
        (b"SCARD", [_, key]) => read_set(key, held, replies, |set, replies| {
            write!(replies, ":{}\r\n", set.len()).ok()
        })?,
        (b"SPOP", [_, key]) => match change_set(key, false, held, |set| set.pop(1))? {
            Ok(Some(names)) => bulk(&names[0], replies)?,
            Ok(None) => missing(protocol, replies),
            Err(error) => replies.extend(error.as_bytes()),
        },
        (b"SPOP", [_, key, count]) => {
            let popped = match parse_number(count, 0..=i64::MAX) {
                Some(count) => change_set(key, false, held, |set| set.pop(count as usize))?,
                None => Err(NOT_A_COUNT),
            };
            match popped {
                Ok(names) => {
                    let names = names.unwrap_or_default();
                    bulks(set_kind(protocol), names.len(), names.iter(), replies)?;
                }
                Err(error) => replies.extend(error.as_bytes()),
            }
        }
        (b"SISMEMBER" | b"SPOP", [_, _, _, _, ..]) => replies.extend(SYNTAX_ERROR.as_bytes()),
        (b"SMISMEMBER", [_, key, names @ ..]) if !names.is_empty() => {
            contains_each(key, names, held, replies)?
        }
        (b"SRANDMEMBER", [_, key, options @ ..]) => {
            random_members(key, options, protocol, held, replies)?
        }
        (b"SMOVE", [_, from, to, member]) => move_member(from, to, member, held, replies)?,
        (b"SINTER" | b"SUNION" | b"SDIFF", [_, sources @ ..]) if !sources.is_empty() => {
            combine(name, None, sources, protocol, held, replies)?
        }
        (b"SINTERCARD", [_, count, arguments @ ..]) if !arguments.is_empty() => {
            count_shared(count, arguments, held, replies)?
        }
        (b"SINTERSTORE" | b"SUNIONSTORE" | b"SDIFFSTORE", [_, target, sources @ ..])
            if !sources.is_empty() =>
        {
            combine(name, Some(target), sources, protocol, held, replies)?
        }
        (b"SSCAN", [_, key, cursor, options @ ..]) => {
            scan::fields(name, key, cursor, options, held, replies)?
        }
        _ => wrong_number(name, replies),
    }
    Some(())
}
